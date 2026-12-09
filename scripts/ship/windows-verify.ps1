# Check the Windows download end to end: unzip the zip scripts/ship/windows-zip.sh
# built into a fresh folder, run Bloom's headless tests against that Bloom.exe
# (project saved, reopened, rendered; a plugin scanned, inserted and heard),
# then, where the machine has an output device, run it on the device and
# require its blocks to advance at the device's rate. Exits non-zero on any
# failure.
#
#   powershell -ExecutionPolicy Bypass -File scripts\ship\windows-verify.ps1 [-NoDevice]
param([switch]$NoDevice)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot\..\.."
Set-Location $root
# A desktop session has no HOME; an SSH one does, and it would hide a wrong folder.
Remove-Item Env:HOME -ErrorAction SilentlyContinue
$zip = Get-ChildItem build\Bloom-*-windows-*.zip | Sort-Object LastWriteTime | Select-Object -Last 1
if (-not $zip) { "no build\Bloom-*-windows-*.zip: run scripts/ship/windows-zip.sh first"; exit 1 }
$fresh = Join-Path $env:TEMP "bloom-verify"
if (Test-Path $fresh) { Remove-Item -Recurse -Force $fresh }
Expand-Archive -Path $zip.FullName -DestinationPath $fresh
$exe = (Get-ChildItem -Recurse $fresh -Filter Bloom.exe | Select-Object -First 1).FullName
"zip: $($zip.Name)  $($zip.Length) bytes  sha256 $((Get-FileHash $zip.FullName -Algorithm SHA256).Hash)"
"signature: $((Get-AuthenticodeSignature $exe).Status)"

$env:BLOOM_BIN = $exe
$ErrorActionPreference = 'Continue'
cargo nextest run --locked --profile ci -p bitdepth-daw --test headless --test windows_exe
if ($LASTEXITCODE -ne 0) { "FAIL: the headless tests against the packaged Bloom.exe"; exit 1 }
if ($NoDevice) { "PASS (no device run)"; exit 0 }

# On the real device: the engine's blocks advance at the device's rate.
$ErrorActionPreference = 'Stop'
$port = 47123
$log = Join-Path $fresh "device.log"
$p = Start-Process -FilePath $exe -ArgumentList 'open', '--headless', '--port', $port, '--buffer', '256', '--profile', (Join-Path $fresh 'profile') `
    -RedirectStandardOutput $log -RedirectStandardError "$log.err" -PassThru -WindowStyle Hidden
try {
    Start-Sleep -Seconds 8
    $base = "http://127.0.0.1:$port"
    $state = Invoke-RestMethod "$base/api/state"
    "device: " + ($state.device | ConvertTo-Json -Compress)
    $a = Invoke-RestMethod "$base/api/perf"; $t0 = Get-Date
    Start-Sleep -Seconds 4
    $b = Invoke-RestMethod "$base/api/perf"; $dt = ((Get-Date) - $t0).TotalSeconds
    $rate = ($b.blocks - $a.blocks) / $dt
    $want = $b.sample_rate / $b.buffer_frames
    "blocks/s: {0:N1} over {1:N2} s (a full block every {2:N1}/s); overloads {3}, late blocks {4}" -f $rate, $dt, $want, $b.overloads, $b.late_blocks
} finally {
    Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
}
if ($null -ne $state.error -and $state.error -ne '') { "FAIL: $($state.error)"; exit 1 }
if ($rate -lt 0.9 * $want) { "FAIL: blocks do not advance at the device's rate"; exit 1 }
"PASS"
