[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'Medium')]
param(
    [string]$BuildPath
)

$ErrorActionPreference = 'Stop'
# Not a parameter default: $PSScriptRoot can be empty there under "powershell -File" in 5.1.
if (-not $BuildPath) { $BuildPath = Join-Path $PSScriptRoot '..\..\..\outputs\sky-feather' }
# The whole publish folder is installed: the pen profiles lie in Profiles beside the exe.
$build = Get-Item -LiteralPath $BuildPath
if ($build.PSIsContainer) { $buildFolder = $build.FullName } else { $buildFolder = $build.DirectoryName }
$profiles = @(Get-ChildItem -LiteralPath (Join-Path $buildFolder 'Profiles') -Filter '*.json' -ErrorAction SilentlyContinue)
if (-not (Test-Path -LiteralPath (Join-Path $buildFolder 'sky-feather.exe')) -or $profiles.Count -eq 0) {
    throw ("$buildFolder does not hold sky-feather.exe and Profiles\*.json. " +
        'Publish first (see README-RU.md); the publish folder is outputs\sky-feather.')
}

$installDirectory = Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather'
$installedExe = Join-Path $installDirectory 'sky-feather.exe'
$sessionId = (Get-Process -Id $PID).SessionId
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
$elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (Get-Process -Name 'sky-feather' -ErrorAction SilentlyContinue | Where-Object SessionId -EQ $sessionId) {
    throw "Sky Feather is running. Close it with Exit in its tray icon's menu and run this script again."
}

if ($PSCmdlet.ShouldProcess($installedExe, 'Install Sky Feather and start it')) {
    # A Setup.exe copy counts as an installation too: its person may have switched the autostart off.
    $setupExe = Join-Path $env:LOCALAPPDATA 'SkyFeather\current\sky-feather.exe'
    $firstInstall = -not (Test-Path -LiteralPath $installedExe) -and -not (Test-Path -LiteralPath $setupExe)
    New-Item -ItemType Directory -Path $installDirectory -Force | Out-Null
    Get-ChildItem -LiteralPath $buildFolder | Copy-Item -Destination $installDirectory -Recurse -Force
    # Older installations started by a scheduled task and have no Run entry.
    $taskWasOn = @(Get-ScheduledTask -TaskName 'SkyFeather' -ErrorAction SilentlyContinue |
        Where-Object State -NE 'Disabled').Count -gt 0
    Unregister-ScheduledTask -TaskName 'SkyFeather' -Confirm:$false -ErrorAction SilentlyContinue

    # The same value as AutoStartManager writes. An entry that the person removed must not come back.
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    if ($firstInstall -or $taskWasOn -or ((Get-Item -LiteralPath $runKey).GetValueNames() -contains 'SkyFeather')) {
        New-ItemProperty -Path $runKey -Name 'SkyFeather' -PropertyType String -Value ('"' + $installedExe + '" --autostart') -Force | Out-Null
    }
    if ($firstInstall) {
        # A "switched off" mark left by an earlier installation.
        $approvedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
        Remove-ItemProperty -LiteralPath $approvedKey -Name 'SkyFeather' -ErrorAction SilentlyContinue
    }

    Write-Output "Installed: $installedExe"
    # Started from here it would keep administrator rights, in a folder that any program of this user can change.
    if ($elevated) {
        Write-Output ('Sky Feather was not started, because this script runs as administrator. Start it from its ' +
            'folder in the ordinary way; if autostart is on, it also starts at the next sign-in.')
    } else {
        Start-Process -FilePath $installedExe
    }
}
