[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
param(
    [string]$BuildPath = (Join-Path $PSScriptRoot '..\..\..\outputs\SkyFeather\sky-feather.exe')
)

$ErrorActionPreference = 'Stop'
$resolvedBuild = (Resolve-Path -LiteralPath $BuildPath).Path
$installDirectory = Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather'
$installedExe = Join-Path $installDirectory 'sky-feather.exe'

if ($PSCmdlet.ShouldProcess($installedExe, 'Install SkyFeather and create a logon task')) {
    New-Item -ItemType Directory -Path $installDirectory -Force | Out-Null
    Copy-Item -LiteralPath $resolvedBuild -Destination $installedExe -Force
    Unregister-ScheduledTask -TaskName 'SkyFeather' -Confirm:$false -ErrorAction SilentlyContinue
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    New-ItemProperty -Path $runKey -Name 'SkyFeather' -PropertyType String -Value ('"' + $installedExe + '"') -Force | Out-Null
    Start-Process -FilePath $installedExe
    Write-Output "Installed: $installedExe"
}
