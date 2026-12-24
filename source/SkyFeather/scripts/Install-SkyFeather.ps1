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
    # A profile that the person changed or added in the installed folder goes to the folder of their
    # own profiles before the copy: those win over the shipped ones and survive updates.
    # The hashes of the profiles this script installed are kept beside them: a file with one of
    # those hashes is an older shipped profile, not the person's, and must not win over the new one.
    $installedProfiles = Join-Path $installDirectory 'Profiles'
    $buildProfiles = Join-Path $buildFolder 'Profiles'
    $shippedRecord = Join-Path $installDirectory 'shipped-profiles.txt'
    # Every profile a release has shipped so far (SHA-256 of the file as checked out with LF and with CRLF): a
    # copy made by hand, or by a script from before the record, is known by these. A new or changed file in
    # Profiles gets its two lines here (Test-Scripts.ps1 fails without them); no line is ever removed.
    $everShipped = @(
        '0C5193CFD12686279B566A0BE95270DF11ABEEC3160AC707D919F474F210583D', # wacf2200.json since 1.0.0
        '096BDDB2179F908C60FC7BFFD44E36D43DAE67F366B4357AAE982D1A49FB1516'
    )
    $knownShipped = @($everShipped)
    if (Test-Path -LiteralPath $shippedRecord) { $knownShipped += @(Get-Content -LiteralPath $shippedRecord) }
    if (Test-Path -LiteralPath $installedProfiles) {
        $userProfiles = Join-Path $env:APPDATA 'SkyFeather\Profiles'
        foreach ($file in @(Get-ChildItem -LiteralPath $installedProfiles -File -Force)) {
            $shipped = Join-Path $buildProfiles $file.Name
            $hash = (Get-FileHash -LiteralPath $file.FullName).Hash
            if ((Test-Path -LiteralPath $shipped) -and (Get-FileHash -LiteralPath $shipped).Hash -eq $hash) {
                continue
            }
            if ($knownShipped -contains $hash) {
                # The copy below replaces it; one that this build no longer has goes.
                if (-not (Test-Path -LiteralPath $shipped)) { Remove-Item -LiteralPath $file.FullName -Force }
                continue
            }
            New-Item -ItemType Directory -Path $userProfiles -Force | Out-Null
            $target = Join-Path $userProfiles $file.Name
            $note = ''
            if (Test-Path -LiteralPath $target) {
                # The program reads only *.json: under a dated name the file is kept and not used.
                $target = $target + '.' + (Get-Date -Format 'yyyyMMdd-HHmmss')
                $note = '. The file of that name already there stays in use.'
            }
            # Not Move-Item: it reads [ and ] in -Destination as a pattern. Move never overwrites.
            [System.IO.File]::Move($file.FullName, $target)
            Write-Output ("Kept your profile $($file.Name): moved to $target" + $note)
        }
    }
    Get-ChildItem -LiteralPath $buildFolder | Copy-Item -Destination $installDirectory -Recurse -Force
    if (Test-Path -LiteralPath $buildProfiles) {
        $nowShipped = @(Get-ChildItem -LiteralPath $buildProfiles -File -Force |
            ForEach-Object { (Get-FileHash -LiteralPath $_.FullName).Hash })
        Set-Content -LiteralPath $shippedRecord -Value @(@($knownShipped) + $nowShipped | Sort-Object -Unique)
    }
    # Older installations started by a scheduled task and have no Run entry.
    $taskWasOn = @(Get-ScheduledTask -TaskName 'SkyFeather' -ErrorAction SilentlyContinue |
        Where-Object State -NE 'Disabled').Count -gt 0
    Unregister-ScheduledTask -TaskName 'SkyFeather' -Confirm:$false -ErrorAction SilentlyContinue

    # The same value as AutoStartManager writes. An entry that the person removed must not come back, and a
    # command of the person's own stays. As AutoStartManager.IsPersonsCommand tells them: a command whose
    # program is a sky-feather.exe, of any copy, is ours.
    $runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    # An account that has never had an autostart entry has no Run key at all.
    $key = Get-Item -LiteralPath $runKey -ErrorAction SilentlyContinue
    $hasEntry = $null -ne $key -and ($key.GetValueNames() -contains 'SkyFeather')
    $entry = ''
    if ($hasEntry) { $entry = [string]$key.GetValue('SkyFeather') }
    $program = $entry.Trim()
    if ($program.StartsWith('"')) { $program = ($program.Substring(1) -split '"', 2)[0] }
    elseif ($program -match '^(.*?\.exe)(\s|$)') { $program = $Matches[1] }
    else { $program = ($program -split '\s+', 2)[0] }
    $ownEntry = (($program -split '[\\/]')[-1]) -ieq 'sky-feather.exe'
    # An empty value is nobody's command (IsPersonsCommand).
    if ($hasEntry -and -not $ownEntry -and -not [string]::IsNullOrWhiteSpace($entry)) {
        Write-Output "The autostart entry is your own command and was not changed: $entry"
    } elseif ($firstInstall -or $taskWasOn -or $hasEntry) {
        if ($null -eq $key) { New-Item -Path $runKey -Force | Out-Null }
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
