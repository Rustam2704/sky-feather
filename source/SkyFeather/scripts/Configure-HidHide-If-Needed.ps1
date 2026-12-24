[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [string]$SkyFeatherPath = (Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather\sky-feather.exe'),
    [string]$HidHideInstaller
)

$ErrorActionPreference = 'Stop'
# Not a parameter default: $PSScriptRoot can be empty there under "powershell -File" in 5.1.
if (-not $HidHideInstaller) { $HidHideInstaller = Join-Path $PSScriptRoot '..\..\third-party\HidHide\release\HidHide_1.5.230_x64.exe' }
$physicalPen = Get-PnpDevice -PresentOnly | Where-Object {
    $_.InstanceId -Like 'HID\WACF2200*' -and $_.FriendlyName -eq 'HID-compliant pen'
} | Select-Object -First 1

if (-not $physicalPen) {
    Write-Output 'No separate Microsoft pen collection exists; HidHide is not required.'
    return
}

$cli = Join-Path $env:ProgramFiles 'Nefarius Software Solutions\HidHide\HidHideCLI.exe'
if (-not (Test-Path -LiteralPath $cli)) {
    if (-not (Test-Path -LiteralPath $HidHideInstaller)) { throw "HidHide installer not found: $HidHideInstaller" }
    if ($PSCmdlet.ShouldProcess('HidHide', 'Install signed HID filter; a restart is required')) {
        Start-Process -FilePath $HidHideInstaller -Wait
        Write-Output 'Restart Windows, then run this script again to configure the physical pen collection.'
    }
    return
}

if ($PSCmdlet.ShouldProcess($physicalPen.InstanceId, 'Hide only the duplicate physical pen from ordinary apps and allow SkyFeather')) {
    & $cli --app-reg $SkyFeatherPath --dev-hide $physicalPen.InstanceId --cloak-on
    Write-Output "Hidden duplicate collection: $($physicalPen.InstanceId)"
}
