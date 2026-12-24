# Runs in CI on a clean Windows runner, never on a person's computer: it runs the Windows scripts beside it
# under Windows PowerShell 5.1. It installs the publish folder for this account and removes it afterwards.
param([Parameter(Mandatory)][string]$Build)
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions.' }

$Build = (Get-Item -LiteralPath $Build).FullName
$install = Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather'
$installedExe = Join-Path $install 'sky-feather.exe'
$installed = Join-Path $install 'Profiles\wacf2200.json'
$data = Join-Path $env:APPDATA 'SkyFeather'
$own = Join-Path $data 'Profiles'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approvedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$ownValue = '"' + $installedExe + '" --autostart'
$temp = Join-Path $env:TEMP ('SkyFeather-Test-' + [Guid]::NewGuid())
$installScript = Join-Path $PSScriptRoot 'Install-SkyFeather.ps1'

function Invoke-Script([string]$name) {
    # 'Stop' would turn the first stderr line of the child into an error of this script.
    $ErrorActionPreference = 'Continue'
    $path = Join-Path $PSScriptRoot $name
    $lines = @(powershell.exe -NoProfile -ExecutionPolicy Bypass -File $path @args 2>&1 | ForEach-Object { "$_" })
    $code = $LASTEXITCODE
    $lines | ForEach-Object { Write-Host "  | $_" }
    return New-Object psobject -Property @{ Code = $code; Lines = $lines }
}
function Stop-Installed {
    $copies = @(Get-Process -Name sky-feather -ErrorAction SilentlyContinue | Where-Object Path -EQ $installedExe)
    if ($copies.Count -gt 0) {
        $copies | Stop-Process -Force
        $copies | Wait-Process
    }
}
function Install-Build([string]$folder) {
    $result = Invoke-Script 'Install-SkyFeather.ps1' -BuildPath $folder
    Stop-Installed
    if ($result.Code -ne 0) { throw "Install-SkyFeather.ps1: expected exit code 0, found $($result.Code)" }
    return $result.Lines
}
# The runner's account has no Run key before the first install: the install script has to make it.
function Get-RunValue {
    $key = Get-Item -LiteralPath $runKey -ErrorAction SilentlyContinue
    if ($null -ne $key) { $key.GetValue('SkyFeather') }
}
function Assert-RunValue($expected, [string]$when) {
    $found = Get-RunValue
    if ($found -cne $expected) { throw "${when}: expected the Run value [$expected], found [$found]" }
}
function Assert-SameFile([string]$expected, [string]$found, [string]$when) {
    if (-not (Test-Path -LiteralPath $found)) { throw "${when}: expected $found, found nothing" }
    $want = (Get-FileHash -LiteralPath $expected).Hash
    $have = (Get-FileHash -LiteralPath $found).Hash
    if ($want -ne $have) { throw "${when}: expected $found to equal $expected (SHA-256 $want), found $have" }
}
function Assert-Content([string]$path, [string]$expected, [string]$when) {
    if (-not (Test-Path -LiteralPath $path)) { throw "${when}: expected $path, found nothing" }
    $found = [IO.File]::ReadAllText($path)
    if ($found -cne $expected) { throw "${when}: expected [$expected] in $path, found [$found]" }
}

try {
    if ($PSVersionTable.PSEdition -ne 'Desktop') {
        throw "expected Windows PowerShell 5.1 (Desktop), found $($PSVersionTable.PSEdition) $($PSVersionTable.PSVersion)"
    }
    Write-Output "ok: Windows PowerShell $($PSVersionTable.PSVersion)"

    foreach ($script in @(Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*.ps1' -File)) {
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($script.FullName, [ref]$null, [ref]$errors)
        if ($errors.Count -gt 0) {
            throw "$($script.Name): expected no parse error, found: $(($errors | ForEach-Object { "$_" }) -join '; ')"
        }
        Write-Output "ok: $($script.Name) parses"
    }

    $text = [IO.File]::ReadAllText($installScript)
    $block = [regex]::Match($text, '(?ms)\$everShipped = @\((.*?)^[ \t]*\)[ \t\r]*$')
    if (-not $block.Success) { throw 'expected the list $everShipped = @( ... ) in Install-SkyFeather.ps1, found none' }
    $everShipped = @([regex]::Matches($block.Groups[1].Value, '\b[0-9A-Fa-f]{64}\b') | ForEach-Object { $_.Value })
    $shippedNow = @(Get-ChildItem -LiteralPath (Join-Path $Build 'Profiles') -Filter '*.json' -File)
    if ($shippedNow.Count -eq 0) { throw "expected profiles in $Build\Profiles, found none" }
    foreach ($file in $shippedNow) {
        $hash = (Get-FileHash -LiteralPath $file.FullName).Hash
        if ($everShipped -notcontains $hash) {
            throw "add the two hashes of $($file.Name) to `$everShipped in Install-SkyFeather.ps1 (this build's: $hash)"
        }
    }
    Write-Output 'ok: $everShipped holds every shipped profile'

    if ((Test-Path -LiteralPath $install) -or (Test-Path -LiteralPath $data) -or $null -ne (Get-RunValue)) {
        throw "expected a clean account, found $install, $data or the Run value SkyFeather"
    }

    $null = Install-Build $Build
    if (-not (Test-Path -LiteralPath $installedExe)) { throw "first install: expected $installedExe, found nothing" }
    Assert-SameFile (Join-Path $Build 'Profiles\wacf2200.json') $installed 'first install'
    if (-not (Test-Path -LiteralPath (Join-Path $install 'shipped-profiles.txt'))) {
        throw 'first install: expected shipped-profiles.txt, found nothing'
    }
    Assert-RunValue $ownValue 'first install'
    Write-Output 'ok: a first install'

    $newer = Join-Path $temp 'newer'
    New-Item -ItemType Directory -Path $temp -Force | Out-Null
    Copy-Item -LiteralPath $Build -Destination $newer -Recurse
    [IO.File]::AppendAllText((Join-Path $newer 'Profiles\wacf2200.json'), "`n")
    $lines = @(Install-Build $newer)
    Assert-SameFile (Join-Path $newer 'Profiles\wacf2200.json') $installed 'an update'
    if (Test-Path -LiteralPath (Join-Path $own 'wacf2200.json')) {
        throw "an update: expected no wacf2200.json in $own, found one"
    }
    $kept = @($lines | Where-Object { $_ -like 'Kept your profile*' })
    if ($kept.Count -ne 0) { throw "an update: expected no 'Kept your profile' line, found: $($kept -join '; ')" }
    Assert-RunValue $ownValue 'an update'
    Write-Output 'ok: an older shipped profile is replaced'

    $changed = '{ "changed": true }'
    $mine = '{ "mine": true }'
    [IO.File]::WriteAllText($installed, $changed)
    [IO.File]::WriteAllText((Join-Path $install 'Profiles\mine.json'), $mine)
    $lines = @(Install-Build $Build)
    Assert-Content (Join-Path $own 'wacf2200.json') $changed "a person's change"
    Assert-Content (Join-Path $own 'mine.json') $mine "a person's own file"
    Assert-SameFile (Join-Path $Build 'Profiles\wacf2200.json') $installed "a person's change"
    $kept = @($lines | Where-Object { $_ -like 'Kept your profile*' })
    if ($kept.Count -ne 2) { throw "a person's files: expected 2 'Kept your profile' lines, found $($kept.Count)" }
    Assert-RunValue $ownValue "a person's files"
    Write-Output "ok: a person's change and own file survive"

    Remove-ItemProperty -LiteralPath $runKey -Name 'SkyFeather'
    $null = Install-Build $Build
    Assert-RunValue $null 'autostart removed by the person'
    Write-Output 'ok: a removed autostart entry is not brought back'

    $command = '"C:\Tools\mine.exe" --flag'
    New-ItemProperty -Path $runKey -Name 'SkyFeather' -PropertyType String -Value $command -Force | Out-Null
    $lines = @(Install-Build $Build)
    Assert-RunValue $command "a person's own command"
    if (@($lines | Where-Object { $_ -like '*was not changed*' }).Count -ne 1) {
        throw "a person's own command: expected one output line that says the entry was not changed"
    }
    Write-Output "ok: a person's own autostart command is left alone"

    $result = Invoke-Script 'Configure-HidHide-If-Needed.ps1'
    $message = 'No separate Microsoft pen collection exists; HidHide is not required.'
    if ($result.Code -ne 0 -or $result.Lines -notcontains $message) {
        throw "Configure-HidHide-If-Needed.ps1: expected exit code 0 and [$message], found $($result.Code) and [$($result.Lines -join ' ')]"
    }
    Write-Output 'ok: HidHide is not required without a Wacom pen'

    $empty = Join-Path $temp 'no-backup'
    New-Item -ItemType Directory -Path $empty -Force | Out-Null
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    $message = 'Run this rollback script as Administrator'
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { $message = 'No Wacom backup' }
    $result = Invoke-Script 'Restore-Wacom.ps1' -BackupFolder $empty
    # An error text is wrapped at the console width, also inside a word: compared without white space.
    $found = ($result.Lines -join '') -replace '\s', ''
    if ($result.Code -eq 0 -or -not $found.Contains(($message -replace '\s', ''))) {
        throw "Restore-Wacom.ps1: expected a failure with [$message], found exit code $($result.Code) and [$($result.Lines -join ' ')]"
    }
    Write-Output "ok: Restore-Wacom.ps1 refuses: $message"
}
finally {
    Stop-Installed
    Remove-ItemProperty -LiteralPath $runKey -Name 'SkyFeather' -ErrorAction SilentlyContinue
    Remove-ItemProperty -LiteralPath $approvedKey -Name 'SkyFeather' -ErrorAction SilentlyContinue
    foreach ($folder in @($install, $data, $temp)) {
        if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
    }
}
# The last child failed on purpose, and the runner ends the step with $LASTEXITCODE.
$global:LASTEXITCODE = 0
