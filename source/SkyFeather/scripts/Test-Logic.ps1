if (-not $env:GITHUB_ACTIONS) { throw 'Only for GitHub Actions.' }

# The logic checks of SkyFeather.SelfTest on this Windows runner: one process per case, each from empty data folders.
$ErrorActionPreference = 'Stop'
# Exit codes are read here, after every program.
$PSNativeCommandUseErrorActionPreference = $false

$selfTest = Join-Path $PSScriptRoot '..' 'SkyFeather.SelfTest'
dotnet build (Join-Path $selfTest 'SkyFeather.SelfTest.csproj') -c Release
if ($LASTEXITCODE -ne 0) { throw "The build of SelfTest failed ($LASTEXITCODE)." }

$exe = Get-ChildItem -Path (Join-Path $selfTest 'bin' 'Release') -Recurse -Filter 'SkyFeather.SelfTest.exe' |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $exe) { throw 'SkyFeather.SelfTest.exe was not built.' }

& $exe | Out-Host
if ($LASTEXITCODE -ne 0) { throw "SelfTest failed ($LASTEXITCODE)." }

$names = @(& $exe --ci-list)
if ($LASTEXITCODE -ne 0 -or $names.Count -eq 0) { throw "No list of cases ($LASTEXITCODE)." }

$folders = @((Join-Path $env:APPDATA 'SkyFeather'), (Join-Path $env:LOCALAPPDATA 'SkyFeather'))
function Remove-DataFolders {
    foreach ($folder in $folders) {
        if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
    }
}

$failed = @()
foreach ($name in $names) {
    Remove-DataFolders
    Write-Host "===== $name"
    & $exe --ci-case $name | Out-Host
    if ($LASTEXITCODE -ne 0) { $failed += "$name (exit $LASTEXITCODE)" }
}
Remove-DataFolders

if ($failed.Count -gt 0) {
    Write-Host "Failed cases: $($failed -join ', ')"
    exit 1
}
Write-Host "All $($names.Count) cases passed."
exit 0
