# Runs on Windows, started by test-windows.sh: every test program in the
# "tests" folder beside this file, three at a time, each single-threaded with
# two minutes at most, away from the real settings. Logs go to "logs".
# A login over SSH cannot use Credential Manager, so the one test that needs it
# runs in the session of whoever is logged in at the desktop.
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$logs = Join-Path $here 'logs'
if (Test-Path $logs) { Remove-Item -Recurse $logs }
New-Item -ItemType Directory $logs | Out-Null
$env:POUNCELOT_HOME = Join-Path $here 'home'
$bad = 0
$desktopTest = 'credential_manager_round_trip'
Set-Location (Join-Path $here 'tests')
# Largest first: they take the longest.
$waiting = [Collections.Queue]@(Get-ChildItem *.exe | Where-Object Name -ne 'pouncelot.exe' |
    Sort-Object Length -Descending)
$running = @()
while ($waiting.Count -or $running.Count) {
    while ($waiting.Count -and $running.Count -lt 3) {
        $exe = $waiting.Dequeue()
        $log = Join-Path $logs $exe.BaseName
        $p = Start-Process $exe.FullName "--test-threads=1 --skip $desktopTest" -PassThru -NoNewWindow `
            -RedirectStandardOutput "$log.out" -RedirectStandardError "$log.err"
        $null = $p.Handle  # without this the exit code is lost
        $running += @{ Name = $exe.BaseName; Log = $log; Process = $p; Until = (Get-Date).AddMinutes(2) }
    }
    Start-Sleep -Milliseconds 100
    $still = @()
    foreach ($r in $running) {
        if ($r.Process.HasExited) { $r.Process.WaitForExit(); $code = $r.Process.ExitCode }
        elseif ((Get-Date) -gt $r.Until) { $r.Process.Kill(); $r.Process.WaitForExit(); $code = 'TIMEOUT' }
        else { $still += $r; continue }
        if ($code -ne 0) { $bad++ }
        $result = (Select-String "$($r.Log).out" -Pattern '^test result' | Select-Object -Last 1).Line
        "$($r.Name) exit=$code $result"
        Select-String "$($r.Log).out" -Pattern '^test .*FAILED$' | ForEach-Object { "    $($_.Line)" }
    }
    $running = $still
}
$log = Join-Path $logs 'desktop'
$exe = Get-ChildItem device_manager-*.exe | Where-Object { (& $_.FullName --list $desktopTest) -match ': test$' } |
    Select-Object -First 1
if (-not $exe) { $bad++; "$desktopTest not found" }
else {
    $run = "`$p = Start-Process '$($exe.FullName)' $desktopTest -PassThru -Wait -WindowStyle Hidden -RedirectStandardOutput '$log.out' -RedirectStandardError '$log.err'; Set-Content '$log.code' `$p.ExitCode"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($run))
    $task = 'pouncelot-desktop-test'
    Register-ScheduledTask $task -Force `
        -Action (New-ScheduledTaskAction -Execute powershell.exe -Argument "-NoProfile -WindowStyle Hidden -EncodedCommand $encoded") `
        -Principal (New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive) | Out-Null
    Start-ScheduledTask $task
    foreach ($i in 1..40) { if (Test-Path "$log.code") { break }; Start-Sleep -Milliseconds 500 }
    Unregister-ScheduledTask $task -Confirm:$false
    if (-not (Test-Path "$log.code")) { "$desktopTest NOT RUN: nobody is logged in at the desktop" }
    elseif ((Get-Content "$log.code") -ne '0') { $bad++; "$desktopTest FAILED"; Get-Content "$log.out" }
    else { "$desktopTest ok" }
}
"programs that failed: $bad"
exit $bad
