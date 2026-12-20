<#
.SYNOPSIS
  Probe a ThinkPad for Lenovo Fn hotkey events exposed through WMI/ACPI.

.DESCRIPTION
  Read-only diagnostic for pressedkeyboard. It enumerates Lenovo/ACPI/hotkey
  related WMI classes, subscribes to candidate extrinsic event classes, and
  logs anything that fires while you press Fn combinations. It changes no
  settings, installs nothing, and needs no administrator rights in most cases.

  Run from PowerShell:
    powershell -ExecutionPolicy Bypass -File .\probe-lenovo-fn-events.ps1

  A log file is written next to the script (or to the Desktop if that folder
  is not writable). Send the log back for analysis.
#>
param(
    [int]$DurationSeconds = 120
)

$ErrorActionPreference = "Continue"
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$logName = "lenovo-fn-probe-$stamp.log"
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not $scriptDir) { $scriptDir = (Get-Location).Path }
$logPath = Join-Path $scriptDir $logName

function Write-Log {
    param([string]$Message)
    $line = "[{0}] {1}" -f (Get-Date -Format "HH:mm:ss.fff"), $Message
    Write-Host $line
    try { Add-Content -Path $logPath -Value $line -Encoding UTF8 } catch { }
}

Write-Log "Lenovo Fn WMI/ACPI probe started. Log: $logPath"

# --- Machine identity (model only, no serial numbers) ---
try {
    $cs = Get-CimInstance -ClassName Win32_ComputerSystem -ErrorAction Stop
    Write-Log "Manufacturer: $($cs.Manufacturer)  Model: $($cs.Model)"
} catch {
    Write-Log "Win32_ComputerSystem read failed: $($_.Exception.Message)"
}
try {
    $os = Get-CimInstance -ClassName Win32_OperatingSystem -ErrorAction Stop
    Write-Log "OS: $($os.Caption) $($os.Version)"
} catch { }

# --- Lenovo hotkey services / processes / registry (presence only) ---
foreach ($svcName in @("HotkeyService", "LenovoHotkeyService", "TPHKLOAD", "LenovoFnAndFunctionKeys")) {
    $svc = Get-Service -Name $svcName -ErrorAction SilentlyContinue
    if ($svc) { Write-Log "Service $svcName : $($svc.Status)" }
}
Get-Process -ErrorAction SilentlyContinue |
    Where-Object { $_.ProcessName -match "hotkey|lenovo|tphk|fnctrl" } |
    ForEach-Object { Write-Log "Process: $($_.ProcessName) (pid $($_.Id))" }
foreach ($regPath in @("HKLM:\SOFTWARE\Lenovo\Hotkey", "HKLM:\SOFTWARE\Lenovo\TPHOTKEY")) {
    if (Test-Path $regPath) { Write-Log "Registry key present: $regPath" }
}

# --- PnP devices that look like Lenovo ACPI / vendor devices ---
try {
    Get-PnpDevice -ErrorAction Stop |
        Where-Object { $_.InstanceId -match "ACPI\\LEN|VEN_LEN|ACPI\\VPC" } |
        ForEach-Object {
            Write-Log "PnP: $($_.InstanceId)  $($_.FriendlyName)  status=$($_.Status)"
        }
} catch {
    Write-Log "Get-PnpDevice failed: $($_.Exception.Message)"
}

# --- Enumerate candidate WMI classes ---
$namePattern = "Lenovo|Hotkey|VPC|Ideapad|Think|FnKey|ACPI"
$namespaces = @("root\WMI", "root\cimv2")
$eventClasses = @()

foreach ($ns in $namespaces) {
    try {
        $classes = Get-CimClass -Namespace $ns -ErrorAction Stop
    } catch {
        Write-Log "Get-CimClass $ns failed: $($_.Exception.Message)"
        continue
    }
    $matching = $classes | Where-Object { $_.CimClassName -match $namePattern }
    Write-Log "Namespace $ns : $($classes.Count) classes, $($matching.Count) name matches"
    foreach ($c in $matching) {
        Write-Log "  class $($c.CimClassName)  super=$($c.CimSuperClassName)"
    }
    # Extrinsic event classes are the ones that can fire spontaneously.
    $extrinsic = $classes | Where-Object {
        $_.CimSuperClassName -eq "__ExtrinsicEvent" -and $_.CimClassName -match $namePattern
    }
    foreach ($c in $extrinsic) {
        $eventClasses += [pscustomobject]@{ Namespace = $ns; ClassName = $c.CimClassName }
    }
    # Also list every extrinsic event class in root\WMI for reference,
    # in case the Fn event hides under an unrelated name.
    if ($ns -eq "root\WMI") {
        $allExtrinsic = $classes | Where-Object { $_.CimSuperClassName -eq "__ExtrinsicEvent" }
        Write-Log "All root\WMI extrinsic event classes ($($allExtrinsic.Count)):"
        foreach ($c in $allExtrinsic) { Write-Log "  event $($c.CimClassName)" }
    }
}

# --- Subscribe to candidate event classes ---
$subscriptions = @()
if ($eventClasses.Count -eq 0) {
    Write-Log "No Lenovo/ACPI/hotkey extrinsic event classes found. Nothing to subscribe to."
    Write-Log "That itself is a result: Fn combos are probably handled inside the Lenovo driver with no public WMI event."
} else {
    foreach ($ec in $eventClasses) {
        $sourceId = "FnProbe-$($ec.ClassName)"
        try {
            $query = "SELECT * FROM $($ec.ClassName)"
            $sub = Register-CimIndicationEvent -Namespace $ec.Namespace -Query $query `
                -SourceIdentifier $sourceId -ErrorAction Stop -Action {
                    $evt = $Event.SourceEventArgs.NewEvent
                    $props = ($evt.CimInstanceProperties |
                        ForEach-Object { "$($_.Name)=$($_.Value)" }) -join "; "
                    $line = "[{0}] EVENT {1} :: {2}" -f (Get-Date -Format "HH:mm:ss.fff"), $Event.SourceIdentifier, $props
                    Write-Host $line -ForegroundColor Green
                    # $using: is not available in event actions; append via a fixed path file.
                    try {
                        Add-Content -Path (Join-Path $env:TEMP "lenovo-fn-probe-events.log") -Value $line -Encoding UTF8
                    } catch { }
                }
            $subscriptions += $sourceId
            Write-Log "Subscribed: $($ec.Namespace) $($ec.ClassName)"
        } catch {
            Write-Log "Subscribe failed for $($ec.ClassName): $($_.Exception.Message)"
        }
    }
}

Write-Host ""
Write-Host "=== Now press each of these once, waiting ~2 seconds between ===" -ForegroundColor Yellow
Write-Host "  Fn alone (hold 2s, release)"
Write-Host "  Fn+Esc (FnLock), Fn+F1 (mute), Fn+F2, Fn+F3 (volume)"
Write-Host "  Fn+F4 (mic), Fn+F5, Fn+F6 (brightness), Fn+F7 (display)"
Write-Host "  Fn+F8 (wireless), Fn+F9 (settings), Fn+F10, Fn+F11, Fn+F12"
Write-Host "  Fn+Space (backlight), Fn+PrtSc, Fn+4 (sleep - only if you want)"
Write-Host "Note the clock time of each press. Listening for $DurationSeconds seconds..."
Write-Host "Press Ctrl+C to stop early."
Write-Host ""

$eventTempLog = Join-Path $env:TEMP "lenovo-fn-probe-events.log"
if (Test-Path $eventTempLog) { Remove-Item $eventTempLog -Force -ErrorAction SilentlyContinue }

try {
    Start-Sleep -Seconds $DurationSeconds
} finally {
    foreach ($sourceId in $subscriptions) {
        Unregister-Event -SourceIdentifier $sourceId -ErrorAction SilentlyContinue
    }
    if (Test-Path $eventTempLog) {
        Write-Log "--- Events captured ---"
        Get-Content $eventTempLog | ForEach-Object { Write-Log $_ }
        Remove-Item $eventTempLog -Force -ErrorAction SilentlyContinue
    } else {
        Write-Log "--- No WMI events captured during the listening window ---"
    }
    Write-Log "Probe finished. Log saved to: $logPath"
    Write-Host ""
    Write-Host "Done. Send this log file back: $logPath" -ForegroundColor Cyan
}
