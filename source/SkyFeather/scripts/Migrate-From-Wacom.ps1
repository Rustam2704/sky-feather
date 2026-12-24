[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [string]$BackupFolder = (Join-Path $env:USERPROFILE 'SkyFeather-Wacom-Backup')
)

$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this migration script as Administrator.'
}
$BackupFolder = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BackupFolder)

# Checks. Nothing is changed until all of them pass.
$pen = @(Get-PnpDevice -PresentOnly | Where-Object InstanceId -Like '*WACF2200*')
if ($pen.Count -eq 0) {
    throw 'No WACF2200 pen device is present. This migration is for that pen only. Nothing was changed.'
}
# The first is where Install-SkyFeather.ps1 puts the program, the second is where Setup.exe does.
$installed = @(
    (Join-Path $env:LOCALAPPDATA 'Programs\SkyFeather\sky-feather.exe'),
    (Join-Path $env:LOCALAPPDATA 'SkyFeather\current\sky-feather.exe')
) | Where-Object { Test-Path -LiteralPath $_ }
if (-not $installed) {
    throw 'Sky Feather is not installed for this user. Install it first. Nothing was changed.'
}

$drivers = @(Get-WindowsDriver -Online | Where-Object ProviderName -Like '*Wacom*' | Sort-Object Driver -Unique)
$service = Get-Service -Name 'WTabletServiceISD' -ErrorAction SilentlyContinue
$apps = @(Get-AppxPackage -Name 'WacomTechnologyCorp.157535B83C264')
if ($drivers.Count -eq 0 -and -not $service -and $apps.Count -eq 0) {
    Write-Host 'No Wacom driver package, service or app was found. Nothing to remove; nothing was changed.'
    return
}

Write-Host 'This will be removed:'
foreach ($driver in $drivers) { Write-Host "  driver package $($driver.Driver): $($driver.OriginalFileName)" }
if ($service) { Write-Host '  service WTabletServiceISD' }
foreach ($app in $apps) { Write-Host "  app $($app.PackageFullName)" }

# reg.exe writes even its success line to stderr. PowerShell ISE turns that into an error, which under
# 'Stop' would end the script halfway, so 'Stop' is off for this one call.
function Invoke-Reg {
    $ErrorActionPreference = 'Continue'
    reg.exe @args 2>&1 | ForEach-Object { "$_" } | Out-Host
}

# Writes the file under a temporary name first, so that a file with the final name is always a whole one.
# A file saved by an earlier run stays: by now the key may hold less than it did then.
function Save-RegistryKey([string]$Key, [string]$File) {
    if (Test-Path -LiteralPath $File) { return }
    $part = "$File.part"
    if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
    Invoke-Reg export $Key $part /y
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $part) -or (Get-Item -LiteralPath $part).Length -eq 0) {
        throw "Could not save the registry key $Key. Nothing was removed."
    }
    Rename-Item -LiteralPath $part -NewName (Split-Path -Path $File -Leaf)
    # With -Confirm the person can answer No to the rename.
    if (-not (Test-Path -LiteralPath $File)) { throw "The registry key $Key was not saved. Nothing was removed." }
}

if ($PSCmdlet.ShouldProcess('Wacom runtime and Lenovo Pen Settings', 'Back up, stop and remove; Microsoft hidi2c remains')) {
    $removedSomething = $false
    try {
        # The backup, complete and checked, before the first removal. The folder only grows.
        $driverRoot = Join-Path $BackupFolder 'drivers'
        $registryRoot = Join-Path $BackupFolder 'registry'
        $listRoot = Join-Path $BackupFolder 'lists'
        New-Item -ItemType Directory -Path $driverRoot, $registryRoot, $listRoot -Force | Out-Null

        foreach ($driver in $drivers) {
            # The driver store folder name carries a hash: the same name is the same package.
            $parent = ''
            if ($driver.OriginalFileName) { $parent = Split-Path -Path $driver.OriginalFileName -Parent }
            $name = ''
            if ($parent) { $name = Split-Path -Path $parent -Leaf }
            if ($name -notlike '*.inf_*') {
                throw "No driver store folder is known for $($driver.Driver). Nothing was removed."
            }

            $saved = Join-Path $driverRoot $name
            if (Test-Path -LiteralPath $saved) {
                # -Filter '*.inf' also returns *.inf_loc (the rule for three-letter extensions), so the
                # extension is compared too.
                if (Get-ChildItem -LiteralPath $saved -Filter '*.inf' -Recurse | Where-Object Extension -EQ '.inf') {
                    continue
                }
                throw "$saved exists but holds no .inf. Move it elsewhere and run again. Nothing was removed."
            }
            $part = "$saved.part"
            if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Recurse -Force }
            New-Item -ItemType Directory -Path $part | Out-Null
            pnputil.exe /export-driver $driver.Driver $part | Out-Host
            if ($LASTEXITCODE -ne 0 -or
                    -not (Get-ChildItem -LiteralPath $part -Filter '*.inf' -Recurse | Where-Object Extension -EQ '.inf') -or
                    -not (Get-ChildItem -LiteralPath $part -Filter '*.cat' -Recurse | Where-Object Extension -EQ '.cat')) {
                throw "Could not export the driver package $($driver.Driver). Nothing was removed."
            }
            Rename-Item -LiteralPath $part -NewName $name
            if (-not (Test-Path -LiteralPath $saved)) {
                throw "The export of $($driver.Driver) was not saved. Nothing was removed."
            }
        }

        $date = Get-Date -Format 'yyyyMMdd-HHmmss'
        if (Test-Path -LiteralPath 'HKCU:\Software\Wacom') {
            Save-RegistryKey 'HKCU\Software\Wacom' (Join-Path $registryRoot 'wacom-user.reg')
        }
        if ($service) {
            # A file from an earlier migration is older than a key that is in use again (restored or updated
            # since). A key marked for deletion means a rerun before the restart: the file stays then.
            $serviceBackup = Join-Path $registryRoot 'wacom-service.reg'
            $serviceKey = 'HKLM:\SYSTEM\CurrentControlSet\Services\WTabletServiceISD'
            if ((Test-Path -LiteralPath $serviceBackup) -and
                    (Get-ItemProperty -LiteralPath $serviceKey -ErrorAction SilentlyContinue).DeleteFlag -ne 1) {
                Rename-Item -LiteralPath $serviceBackup -NewName "wacom-service-$date.reg.old"
                if (Test-Path -LiteralPath $serviceBackup) {
                    throw 'The old service backup was not set aside. Nothing was removed.'
                }
            }
            Save-RegistryKey 'HKLM\SYSTEM\CurrentControlSet\Services\WTabletServiceISD' $serviceBackup
        }

        $pen | Format-List * | Out-File -LiteralPath (Join-Path $listRoot "wacf2200-$date.txt") -Encoding utf8
        pnputil.exe /enum-drivers | Out-File -LiteralPath (Join-Path $listRoot "drivers-$date.txt") -Encoding utf8
        if ($LASTEXITCODE -ne 0) { throw 'Could not list the drivers. Nothing was removed.' }
        $drivers | Format-List * |
            Out-File -LiteralPath (Join-Path $listRoot "wacom-packages-$date.txt") -Encoding utf8
        if ($apps.Count -gt 0) {
            # Restore-Wacom.ps1 reads the Name column.
            $apps | Select-Object Name, PackageFullName, Version, InstallLocation |
                Export-Csv -LiteralPath (Join-Path $listRoot "app-$date.csv") -NoTypeInformation -Encoding UTF8
        }

        # Removal. A failure is remembered and the rest still goes on.
        $failed = @()
        $removedSomething = $true
        Get-Process -Name 'WTabletServiceISD', 'ISD_Settings' -ErrorAction SilentlyContinue |
            Stop-Process -Force -ErrorAction SilentlyContinue
        if ($service) {
            Stop-Service -Name 'WTabletServiceISD' -Force -ErrorAction SilentlyContinue
            sc.exe delete WTabletServiceISD | Out-Host
            # 1072: already marked for deletion, it goes away at the restart.
            if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 1072) {
                $failed += "service WTabletServiceISD (sc.exe exit code $LASTEXITCODE)"
            }
        }

        foreach ($app in $apps) {
            try { Remove-AppxPackage -Package $app.PackageFullName }
            catch { $failed += "app $($app.PackageFullName) ($($_.Exception.Message))" }
        }

        # Published OEM numbers change whenever Windows re-stages a package. Remove
        # every Wacom-authored package instead of relying on stale oemNN.inf names.
        foreach ($driver in $drivers) {
            pnputil.exe /delete-driver $driver.Driver /uninstall /force | Out-Host
            if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) {
                $failed += "driver package $($driver.Driver) (pnputil exit code $LASTEXITCODE)"
            }
        }

        if ($failed.Count -gt 0) { throw ('Still installed: ' + ($failed -join '; ')) }
    }
    finally {
        if ($removedSomething) {
            Write-Host "Backup folder: $BackupFolder"
            Write-Host 'Restart Windows to complete the driver switch to Microsoft hidi2c.'
            if ($drivers.Count -gt 0 -or $service) {
                Write-Host "To go back, run Restore-Wacom.ps1 as Administrator (-BackupFolder `"$BackupFolder`")."
            }
            if ($apps.Count -gt 0) {
                Write-Host 'The Wacom app is not in the backup: to get it back, install it from the Microsoft Store.'
            }
        }
    }
}
