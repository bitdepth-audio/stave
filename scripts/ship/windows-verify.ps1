# Check the Windows download end to end: unzip the zip scripts/ship/windows-zip.sh
# built (the path it prints) into a fresh folder, run Bloom's headless tests
# against that Bloom.exe (project saved, reopened, rendered; a plugin scanned,
# inserted and heard), then, where the machine has an output device, run it on
# the device and require its blocks to advance at the device's rate. Exits
# non-zero on any failure.
#
#   powershell -ExecutionPolicy Bypass -File scripts\ship\windows-verify.ps1 -Zip build\Bloom-<version>-windows-<arch>.zip [-NoDevice]
#
# The device run starts that Bloom.exe on a port the system picks (--port 0)
# and reads the port from the line Bloom prints once its API answers, so what
# is measured is the process started here and no other Bloom on the machine;
# a Bloom that exits at any point fails the run.
param([Parameter(Mandatory = $true)][string]$Zip, [switch]$NoDevice)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\..\.."
Set-Location $root
# A desktop session has no HOME; an SSH one does, and it would hide a wrong folder.
Remove-Item Env:HOME -ErrorAction SilentlyContinue
if (-not (Test-Path -LiteralPath $Zip -PathType Leaf)) { "FAIL: no zip at $Zip (scripts/ship/windows-zip.sh prints the path of the one it built)"; exit 1 }
$zipFile = Get-Item -LiteralPath $Zip
$fresh = Join-Path $env:TEMP "bloom-verify-$PID"
if (Test-Path $fresh) { Remove-Item -Recurse -Force $fresh }
Expand-Archive -LiteralPath $zipFile.FullName -DestinationPath $fresh
$exe = (Get-ChildItem -Recurse $fresh -Filter Bloom.exe | Select-Object -First 1).FullName
if (-not $exe) { "FAIL: no Bloom.exe in $($zipFile.FullName)"; exit 1 }
"zip: $($zipFile.FullName)  $($zipFile.Length) bytes  sha256 $((Get-FileHash $zipFile.FullName -Algorithm SHA256).Hash)"
"exe: $exe"
"signature: $((Get-AuthenticodeSignature $exe).Status)"

$env:BLOOM_BIN = $exe
$ErrorActionPreference = 'Continue'
cargo nextest run --locked --profile ci -p bitdepth-daw --test headless --test windows_exe
if ($LASTEXITCODE -ne 0) { "FAIL: the headless tests against the packaged Bloom.exe"; exit 1 }
if ($NoDevice) { Remove-Item -Recurse -Force $fresh; "PASS (no device run)"; exit 0 }

# On the real device: the engine's blocks advance at the device's rate.
$ErrorActionPreference = 'Stop'
$log = Join-Path $fresh "device.log"
$p = Start-Process -FilePath $exe -ArgumentList 'open', '--headless', '--port', '0', '--buffer', '256', '--profile', (Join-Path $fresh 'profile') `
    -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru -WindowStyle Hidden
# What the Bloom started here printed (it still holds the files open).
function Said {
    foreach ($f in $log, "$log.err") {
        $s = [IO.File]::Open($f, 'Open', 'Read', 'ReadWrite')
        try { (New-Object IO.StreamReader $s).ReadToEnd() } finally { $s.Close() }
    }
}
# Fail if the Bloom started here is gone: nothing that answers after that is it.
function Alive($when) {
    if ($p.HasExited) { throw "the Bloom started here (pid $($p.Id)) exited $when; it said: $(Said)" }
}
$failed = $null
try {
    # The port, from the whole line Bloom prints once its API answers.
    $port = $null
    $deadline = (Get-Date).AddSeconds(120)
    while (-not $port) {
        Alive 'while starting'
        if ((Said)[0] -match '(?m)^Bloom engine API at http://127\.0\.0\.1:(\d+)\r?\n') { $port = [int]$Matches[1]; break }
        if ((Get-Date) -gt $deadline) { throw "Bloom did not say its API answers within 120 s; it said: $(Said)" }
        Start-Sleep -Milliseconds 100
    }
    "started: pid $($p.Id) on port $port"
    $base = "http://127.0.0.1:$port"
    # The device opens after the API answers: wait for its first report.
    $a = $null
    $deadline = (Get-Date).AddSeconds(30)
    while (-not $a) {
        Alive 'before its device ran'
        # /api/perf answers before the device runs (UI and editor timing);
        # its engine figures arrive with `device: true`.
        try { $r = Invoke-RestMethod "$base/api/perf"; if ($r.device) { $a = $r } } catch {}
        if (-not $a) {
            if ((Get-Date) -gt $deadline) { throw "no device ran within 30 s; state: $(Invoke-RestMethod "$base/api/state" | ConvertTo-Json -Compress -Depth 4)" }
            Start-Sleep -Milliseconds 200
        }
    }
    $t0 = Get-Date
    $state = Invoke-RestMethod "$base/api/state"
    Start-Sleep -Seconds 4
    $b = Invoke-RestMethod "$base/api/perf"; $dt = ((Get-Date) - $t0).TotalSeconds
    Alive 'during the device run'
    "device: " + ($state.device | ConvertTo-Json -Compress)
    $rate = ($b.blocks - $a.blocks) / $dt
    $want = $b.sample_rate / $b.buffer_frames
    "blocks/s: {0:N1} over {1:N2} s (a full block every {2:N1}/s); overloads {3}, late blocks {4}" -f $rate, $dt, $want, $b.overloads, $b.late_blocks
} catch {
    $failed = "$_"
} finally {
    Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
}
if ($failed) { "FAIL: $failed"; exit 1 }
if ($null -ne $state.error -and $state.error -ne '') { "FAIL: $($state.error)"; exit 1 }
if ($rate -lt 0.9 * $want) { "FAIL: blocks do not advance at the device's rate"; exit 1 }
# A failed run leaves its folder (the unzipped download and Bloom's logs) to look at.
Wait-Process -Id $p.Id -Timeout 10 -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $fresh
"PASS"
