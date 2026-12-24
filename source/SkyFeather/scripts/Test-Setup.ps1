# Runs in CI on a clean Windows runner, never on a person's computer: it installs the packed Setup.exe and
# checks that the settings survive. It overwrites the Sky Feather data of the account it runs in.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions.' }

$install = Join-Path $env:LOCALAPPDATA 'SkyFeather'
$data = Join-Path $env:APPDATA 'SkyFeather'
$exe = Join-Path $install 'current\sky-feather.exe'

Add-Type -Namespace Native -Name User32 -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string className, string title);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
'@
function Test-SettingsShown {
    # NullString: a plain $null reaches the function as an empty class name.
    $window = [Native.User32]::FindWindow([NullString]::Value, 'Sky Feather')
    return $window -ne [IntPtr]::Zero -and [Native.User32]::IsWindowVisible($window)
}
function Write-OldData {
    New-Item -ItemType Directory -Force (Join-Path $install 'Profiles') | Out-Null
    Set-Content (Join-Path $install 'settings.json') '{ "Language": "RU", "AutoStartEnabled": false }'
    # Not a usable profile: it must be left out, not stop the application.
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

    # A second start shows the window of the copy in the tray and ends.
    if (Test-SettingsShown) { throw 'an autostarted copy shows its window' }
    $second = Start-Process $exe -PassThru
    if (-not $second.WaitForExit(20000)) { throw 'the second copy keeps running' }
    for ($i = 0; $i -lt 20 -and -not (Test-SettingsShown); $i++) { Start-Sleep -Milliseconds 500 }
    if ($app.HasExited -or -not (Test-SettingsShown)) { throw 'the second start did not show the settings window' }
    Write-Output 'ok: a second start shows the settings window'
    Stop-Process $app
}
finally {
    Get-ChildItem $data, $install -Recurse -Filter '*.log' -ErrorAction SilentlyContinue |
        ForEach-Object { "--- $($_.FullName)"; Get-Content $_.FullName }
}
