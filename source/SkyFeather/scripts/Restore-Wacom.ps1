[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [string]$SourceRoot = (Join-Path $PSScriptRoot '..\..')
)

$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this rollback script as Administrator.'
}

$driverBackupRoot = Join-Path $SourceRoot 'vendor\wacom-drivers-all'
$backedUpInfs = Get-ChildItem -LiteralPath $driverBackupRoot -Filter '*.inf' -Recurse -ErrorAction SilentlyContinue |
    Select-Object -ExpandProperty FullName -Unique
$appManifest = Get-ChildItem (Join-Path $SourceRoot 'vendor\lenovo-pen-settings') -Filter 'AppxManifest.xml' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName

if ($PSCmdlet.ShouldProcess('WACF2200', 'Restore backed-up Wacom driver, service, app and user settings')) {
    Get-Process SkyFeather -ErrorAction SilentlyContinue | Stop-Process -Force
    foreach ($inf in $backedUpInfs) { pnputil.exe /add-driver $inf /install }
    if ($appManifest -and (Test-Path -LiteralPath $appManifest)) { Add-AppxPackage -Register $appManifest -DisableDevelopmentMode }
    $registryBackup = Join-Path $SourceRoot 'current-state\wacom-current.reg'
    if (Test-Path -LiteralPath $registryBackup) { reg.exe import $registryBackup | Out-Null }
    Write-Output 'Wacom components restored from the local backup. Restart Windows.'
}
