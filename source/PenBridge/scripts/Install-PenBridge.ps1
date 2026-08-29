[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
param(
    [string]$BuildPath = (Join-Path $PSScriptRoot '..\..\..\outputs\PenBridge\PenBridge.exe')
)

$ErrorActionPreference = 'Stop'
$resolvedBuild = (Resolve-Path -LiteralPath $BuildPath).Path
$installDirectory = Join-Path $env:LOCALAPPDATA 'Programs\PenBridge'
$installedExe = Join-Path $installDirectory 'PenBridge.exe'

if ($PSCmdlet.ShouldProcess($installedExe, 'Install PenBridge and create a logon task')) {
    New-Item -ItemType Directory -Path $installDirectory -Force | Out-Null
    Copy-Item -LiteralPath $resolvedBuild -Destination $installedExe -Force
    Unregister-ScheduledTask -TaskName 'PenBridge' -Confirm:$false -ErrorAction SilentlyContinue
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    New-ItemProperty -Path $runKey -Name 'PenBridge' -PropertyType String -Value ('"' + $installedExe + '"') -Force | Out-Null
    Start-Process -FilePath $installedExe
    Write-Output "Installed: $installedExe"
}
