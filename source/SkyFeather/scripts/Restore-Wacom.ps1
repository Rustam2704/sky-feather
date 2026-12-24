[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [string]$BackupFolder = (Join-Path $env:USERPROFILE 'SkyFeather-Wacom-Backup')
)

$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this rollback script as Administrator.'
}
$BackupFolder = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BackupFolder)

# reg.exe writes even its success line to stderr. PowerShell ISE turns that into an error, which under
# 'Stop' would end the script halfway, so 'Stop' is off for this one call.
function Invoke-Reg {
    $ErrorActionPreference = 'Continue'
    reg.exe @args 2>&1 | ForEach-Object { "$_" } | Out-Host
}

# A *.part folder is an export that did not finish.
# -Filter '*.inf' also returns *.inf_loc (the rule for three-letter extensions).
$driverRoot = Join-Path $BackupFolder 'drivers'
$infs = @()
if (Test-Path -LiteralPath $driverRoot) {
    $infs = @(Get-ChildItem -LiteralPath $driverRoot -Directory |
        Where-Object Name -NotLike '*.part' |
        ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Filter '*.inf' -Recurse -File } |
        Where-Object Extension -EQ '.inf' |
        Select-Object -ExpandProperty FullName)
}
$serviceBackup = Join-Path $BackupFolder 'registry\wacom-service.reg'
if ($infs.Count -eq 0 -and -not (Test-Path -LiteralPath $serviceBackup)) {
    throw ("No Wacom backup in $BackupFolder (neither drivers\...\*.inf nor registry\wacom-service.reg). " +
        'Nothing was changed.')
}

if ($PSCmdlet.ShouldProcess('WACF2200', "Restore the Wacom drivers, service and user settings from $BackupFolder")) {
    $changed = $false
    $failed = @()
    try {
        Get-Process -Name 'sky-feather' -ErrorAction SilentlyContinue |
            Stop-Process -Force -ErrorAction SilentlyContinue

        $changed = $true
        foreach ($inf in $infs) {
            pnputil.exe /add-driver $inf /install | Out-Host
            # 259: the package was added, no device needed it now. 3010: restart needed.
            if (@(0, 259, 3010) -contains $LASTEXITCODE) {
                Write-Host "Driver added: $inf"
            }
            else {
                Write-Host "Driver FAILED (pnputil exit code $LASTEXITCODE): $inf"
                $failed += "driver $inf"
            }
        }

        $serviceKey = 'HKLM:\SYSTEM\CurrentControlSet\Services\WTabletServiceISD'
        if ((Get-ItemProperty -LiteralPath $serviceKey -ErrorAction SilentlyContinue).DeleteFlag -eq 1) {
            Write-Host 'Service FAILED: it still waits for deletion. Restart Windows and run this script again.'
            $failed += 'service WTabletServiceISD'
        }
        elseif (Get-Service -Name 'WTabletServiceISD' -ErrorAction SilentlyContinue) {
            Write-Host 'Service skipped: WTabletServiceISD exists already.'
        }
        elseif (Test-Path -LiteralPath $serviceBackup) {
            Invoke-Reg import $serviceBackup
            if ($LASTEXITCODE -eq 0) {
                Write-Host 'Service restored: it starts after the restart.'
            }
            else {
                Write-Host "Service FAILED (reg.exe exit code $LASTEXITCODE): $serviceBackup"
                $failed += 'service WTabletServiceISD'
            }
        }
        else {
            Write-Host 'Service skipped: the backup does not hold it.'
        }

        $userBackup = Join-Path $BackupFolder 'registry\wacom-user.reg'
        # Migrate never deletes this key: what is there now is newer than the backup.
        if (Test-Path -LiteralPath 'HKCU:\Software\Wacom') {
            Write-Host "User settings skipped: they are still there (backup, if any: $userBackup)."
        }
        elseif (Test-Path -LiteralPath $userBackup) {
            Invoke-Reg import $userBackup
            if ($LASTEXITCODE -eq 0) {
                Write-Host 'User settings restored.'
            }
            else {
                Write-Host "User settings FAILED (reg.exe exit code $LASTEXITCODE): $userBackup"
                $failed += 'user settings'
            }
        }
        else {
            Write-Host 'User settings skipped: the backup does not hold them.'
        }

        # A Microsoft Store app cannot be brought back from these files.
        $appNames = @(Get-ChildItem -LiteralPath (Join-Path $BackupFolder 'lists') -Filter 'app-*.csv' -ErrorAction SilentlyContinue |
            ForEach-Object { Import-Csv -LiteralPath $_.FullName } |
            Select-Object -ExpandProperty Name -Unique)
        foreach ($appName in $appNames) {
            if (Get-AppxPackage -Name $appName) {
                Write-Host "App skipped: $appName is installed."
            }
            else {
                Write-Host "App NOT restored: install it from the Microsoft Store yourself ($appName)."
            }
        }

        if ($failed.Count -gt 0) { throw ('Not restored: ' + ($failed -join '; ')) }
        Write-Host "Restore from $BackupFolder finished."
    }
    finally {
        if ($changed) {
            Write-Host 'Restart Windows.'
            Write-Host ('If Sky Feather starts with Windows, switch its autostart off or uninstall it, ' +
                'otherwise one press of the pen button does two things.')
        }
    }
}
