# Runs in CI on a clean Windows runner, never on a person's computer: it installs the packed Setup.exe and
# checks that the settings survive. It overwrites the Sky Feather data of the account it runs in.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions.' }

$install = Join-Path $env:LOCALAPPDATA 'SkyFeather'
$data = Join-Path $env:APPDATA 'SkyFeather'
$exe = Join-Path $install 'current\sky-feather.exe'

function Write-OldData {
    New-Item -ItemType Directory -Force (Join-Path $install 'Profiles') | Out-Null
    Set-Content (Join-Path $install 'settings.json') '{ "Language": "RU", "AutoStartEnabled": false }'
    Set-Content (Join-Path $install 'Profiles\mine.json') '{}'
}
function Assert-Data([string]$when) {
    $settings = Get-Content -Raw (Join-Path $data 'settings.json') | ConvertFrom-Json
    if ($settings.Language -ne 'RU') { throw "${when}: the settings were lost (Language = $($settings.Language))" }
    if (-not (Test-Path (Join-Path $data 'Profiles\mine.json'))) { throw "${when}: the person's pen profile was lost" }
    Write-Output "ok: $when"
}
function Invoke-Setup {
    $process = Start-Process $Setup '--silent' -PassThru
    if (-not $process.WaitForExit(120000)) { throw 'Setup.exe did not finish in two minutes' }
    if ($process.ExitCode -ne 0) { throw "Setup.exe failed: $($process.ExitCode)" }
    if (-not (Test-Path $exe)) { throw "$exe is missing after Setup.exe" }
}

try {
    # A copy up to 1.0.4 keeps its data in the installation folder, which Setup.exe deletes.
    Write-OldData
    Invoke-Setup
    Assert-Data 'Setup.exe over an old copy'
    Invoke-Setup
    Assert-Data 'Setup.exe over the new copy'

    # The in-app update from 1.0.4: the old data is still in the installation folder at the first start.
    Remove-Item -Recurse -Force $data
    Write-OldData
    $app = Start-Process $exe '--autostart' -PassThru
    if ($app.WaitForExit(20000)) { throw "the application ended at start: $($app.ExitCode)" }
    Assert-Data 'the first start after an update'
    Stop-Process $app
}
finally {
    Get-ChildItem $data, $install -Recurse -Filter '*.log' -ErrorAction SilentlyContinue |
        ForEach-Object { "--- $($_.FullName)"; Get-Content $_.FullName }
}
