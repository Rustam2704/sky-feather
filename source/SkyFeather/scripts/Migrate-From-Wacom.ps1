[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param()

$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this migration script as Administrator.'
}

$skyFeather = Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather\sky-feather.exe'
if (-not (Test-Path -LiteralPath $skyFeather)) { throw "SkyFeather is not installed: $skyFeather" }

$stateDirectory = Join-Path $env:LOCALAPPDATA ('SkyFeather\migration-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $stateDirectory -Force | Out-Null
reg.exe export 'HKCU\Software\Wacom' (Join-Path $stateDirectory 'wacom-user.reg') /y | Out-Null
Get-PnpDevice -PresentOnly | Where-Object InstanceId -Like '*WACF2200*' |
    Format-List * | Out-File (Join-Path $stateDirectory 'wacf2200-before.txt') -Encoding utf8
pnputil.exe /enum-drivers | Out-File (Join-Path $stateDirectory 'drivers-before.txt') -Encoding utf8

if ($PSCmdlet.ShouldProcess('Wacom runtime and Lenovo Pen Settings', 'Stop and remove; Microsoft hidi2c remains')) {
    Get-Process WTabletServiceISD, ISD_Settings -ErrorAction SilentlyContinue | Stop-Process -Force
    Stop-Service WTabletServiceISD -Force -ErrorAction SilentlyContinue
    sc.exe delete WTabletServiceISD | Out-Null

    Get-AppxPackage -Name 'WacomTechnologyCorp.157535B83C264' | Remove-AppxPackage

    # Published OEM numbers change whenever Windows re-stages a package. Remove
    # every Wacom-authored package instead of relying on stale oemNN.inf names.
    $wacomDrivers = Get-WindowsDriver -Online |
        Where-Object ProviderName -Like '*Wacom*' |
        Sort-Object Driver -Unique
    foreach ($driver in $wacomDrivers) {
        pnputil.exe /delete-driver $driver.Driver /uninstall /force
    }

    $configPath = Join-Path $env:APPDATA 'SkyFeather\settings.json'
    if (-not (Test-Path -LiteralPath $configPath)) {
        # Versions up to 1.0.4 kept the settings here.
        $configPath = Join-Path $env:LOCALAPPDATA 'SkyFeather\settings.json'
    }
    if (Test-Path -LiteralPath $configPath) {
        $config = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
        $config.InjectionEnabled = $true
        $config | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $configPath -Encoding utf8
    }
    Get-Process SkyFeather -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Process -FilePath $skyFeather
    Write-Output "Migration backup: $stateDirectory"
    Write-Output 'Restart Windows to complete the driver switch to Microsoft hidi2c.'
}
