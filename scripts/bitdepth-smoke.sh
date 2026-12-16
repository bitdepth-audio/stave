#!/usr/bin/env bash
# Bitdepth DAW end-to-end smoke test over the local API (localhost:7350).
#
#   scripts/bitdepth-smoke.sh            # uses the running app, or launches build/Bloom.app
#   BUILD=1 scripts/bitdepth-smoke.sh    # rebuild build/Bloom.app first (quits a running app)
#   QUICK=1 scripts/bitdepth-smoke.sh    # skip the steps that relaunch the app (kill -9 recovery,
#                                        # a corrupt project at launch) and the huge import
#
# Everything happens in a scratch project in a temp folder, never in the
# user's projects. Main goes to -96 dB (silence) before anything plays, and
# the hardware-capture test signal is cancelled the moment it starts, at
# -60 dBFS, on a port that is not Main's. At the end the project that was
# open before is opened again and the scratch folder is removed.
#
# Each step asserts on /api/state; the first failure exits non-zero with
# what was expected and what the API said.
set -euo pipefail
cd "$(dirname "$0")/.."

API=${BITDEPTH_API:-http://127.0.0.1:7350}
APP=${BITDEPTH_APP:-build/Bloom.app}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/bitdepth-smoke.XXXXXX")
WORK=$(cd "$WORK" && pwd -P)
PROJ="$WORK/Smoke"
ORIG=""
STEP="setup"

# ---------------------------------------------------------------- helpers

log() { printf '\033[1m==> %s\033[0m\n' "$*"; }
fail() {
  printf '\033[31mFAIL [%s]: %s\033[0m\n' "$STEP" "$*" >&2
  [[ -s "$WORK/body" ]] && printf '  last response: %.600s\n' "$(cat "$WORK/body")" >&2
  exit 1
}

cleanup() {
  local code=$?
  set +e
  if curl -s -m 2 "$API/api/state" >/dev/null 2>&1; then
    curl -s -m 10 -X POST "$API/api/stop" >/dev/null
    curl -s -m 10 -X POST "$API/api/capture?op=cancel" >/dev/null
    if [[ -n "$ORIG" ]]; then
      local now
      now=$(curl -s -m 5 "$API/api/state" | python3 -c 'import json,sys; print(json.load(sys.stdin)["folder"])' 2>/dev/null)
      if [[ "$now" != "$ORIG" ]]; then
        curl -s -m 60 -X POST "$API/api/project/open?dir=$(enc "$ORIG")" >/dev/null || echo "could not reopen $ORIG: open it by hand" >&2
      fi
    fi
  fi
  rm -rf "$WORK"
  ((code == 0)) && printf '\033[32mSMOKE PASSED\033[0m\n'
  exit $code
}
trap cleanup EXIT

enc() { python3 -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe="/"))' "$1"; }

# req METHOD PATH → the HTTP status; the body is in $WORK/body.
req() { curl -sS -m "${TIMEOUT:-60}" -o "$WORK/body" -w '%{http_code}' -X "$1" "$API$2" || echo 000; }

# post PATH: must answer 200.
post() {
  local code
  code=$(req POST "$1")
  [[ $code == 200 ]] || fail "POST $1 answered $code"
}

# refuse PATH [WORDS]: must be refused, 400 for a request that cannot be read and
# 409 for one the session cannot carry out (with WORDS in the error, if given).
refuse() {
  local code
  code=$(req POST "$1")
  [[ $code == 409 || $code == 400 ]] || fail "POST $1 should be refused (400 or 409), answered $code"
  if [[ -n "${2:-}" ]]; then grep -qi -- "$2" "$WORK/body" || fail "POST $1: the error should mention \"$2\""; fi
}

cat > "$WORK/q.py" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))
T = {t["id"]: t for t in s["tracks"]}
def track(i): return T[int(i)]
def kinds(k): return [t for t in s["tracks"] if t["kind"] == k]
def clips(i): return track(i)["clips"]
def clip(cid):
    for t in s["tracks"]:
        for c in t["clips"]:
            if c["id"] == int(cid): return c
    return None
def env(i, param):
    for e in track(i)["automation"]:
        if e["param"] == param: return e
    return None
def near(a, b, tol=1e-3): return abs(a - b) <= tol
mode, expr = sys.argv[2], sys.argv[3]
v = eval(expr)
if mode == "val":
    print(v)
elif not v:
    sys.exit(1)
PY

state() { curl -sS -m 10 "$API/api/state" > "$WORK/state.json" || fail "GET /api/state failed"; }
# check DESCRIPTION PYTHON-EXPR: the expression over the fresh state must be true.
check() {
  state
  python3 "$WORK/q.py" "$WORK/state.json" check "$2" 2>"$WORK/err" || fail "$1 (expected: $2) $(tail -1 "$WORK/err")"
}
# val PYTHON-EXPR: print the expression over the fresh state.
val() { state; python3 "$WORK/q.py" "$WORK/state.json" val "$1"; }

# wait_for DESCRIPTION SECONDS PYTHON-EXPR
wait_for() {
  local end=$((SECONDS + $2))
  while ((SECONDS < end)); do
    state 2>/dev/null || true
    python3 "$WORK/q.py" "$WORK/state.json" check "$3" 2>/dev/null && return 0
    sleep 0.5
  done
  fail "$1: not true after $2 s (expected: $3)"
}

api_up() { curl -s -m 2 "$API/api/state" >/dev/null 2>&1; }

# Wait for the API and the audio device (error null, a sample rate).
wait_ready() {
  local end=$((SECONDS + ${1:-90}))
  until api_up; do ((SECONDS < end)) || fail "the API at $API did not come up"; sleep 1; done
  wait_for "the audio device opens" $((end - SECONDS)) 's["device"]["sample_rate"] > 0 and not (s["error"] or "").startswith(("waiting for the audio device", "could not open the audio device"))'
}

launch() {
  [[ -d "$APP" ]] || fail "$APP is missing: run scripts/bundle-bitdepth-app.sh"
  open -g "$APP"
  wait_ready 120
}

app_pid() { pgrep -f "$APP/Contents/MacOS/Bitdepth" | head -1; }

# wav PATH SECONDS RATE CHANNELS FREQ DBFS — a 16-bit sine.
wav() {
  python3 - "$@" <<'PY'
import sys, wave, numpy as np
path, secs, rate, ch, freq, db = sys.argv[1], float(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]), float(sys.argv[5]), float(sys.argv[6])
n = int(secs * rate)
amp = 10 ** (db / 20)
with wave.open(path, "wb") as w:
    w.setnchannels(ch); w.setsampwidth(2); w.setframerate(rate)
    block = rate * 10
    for a in range(0, n, block):
        t = np.arange(a, min(n, a + block)) / rate
        x = (amp * np.sin(2 * np.pi * freq * t) * 32767).astype("<i2")
        w.writeframes(np.repeat(x[:, None], ch, axis=1).tobytes())
PY
}

# wavinfo PATH → "seconds lufs" (BS.1770 K-weighted, ungated; -inf when silent).
wavinfo() {
  python3 - "$1" <<'PY'
import sys, numpy as np
raw = open(sys.argv[1], "rb").read()
assert raw[:4] == b"RIFF" and raw[8:12] == b"WAVE", "not a WAV"
i, fmt, data = 12, None, None
while i + 8 <= len(raw):
    cid, size = raw[i:i+4], int.from_bytes(raw[i+4:i+8], "little")
    body = raw[i+8:i+8+size]
    if cid == b"fmt ": fmt = body
    elif cid == b"data": data = body
    i += 8 + size + (size & 1)
tag, ch, rate = int.from_bytes(fmt[0:2], "little"), int.from_bytes(fmt[2:4], "little"), int.from_bytes(fmt[4:8], "little")
bits = int.from_bytes(fmt[14:16], "little")
if tag == 0xFFFE: tag = int.from_bytes(fmt[24:26], "little")
if tag == 3:
    x = np.frombuffer(data, "<f4").astype(np.float64)
elif bits == 24:
    b = np.frombuffer(data[: len(data) // 3 * 3], np.uint8).reshape(-1, 3).astype(np.int32)
    v = b[:, 0] | (b[:, 1] << 8) | (b[:, 2] << 16)
    x = np.where(v >= 1 << 23, v - (1 << 24), v) / float(1 << 23)
else:
    x = np.frombuffer(data, "<i2") / 32768.0
x = x.reshape(-1, ch)
secs = len(x) / rate
# K-weighting: the two biquads of BS.1770 at this rate.
def biquad(sig, b, a):
    y = np.zeros_like(sig); x1 = x2 = y1 = y2 = 0.0
    out = np.empty_like(sig)
    # vectorised via scipy if present
    try:
        from scipy.signal import lfilter
        return lfilter(b, a, sig)
    except ImportError:
        for n, v in enumerate(sig):
            o = b[0]*v + b[1]*x1 + b[2]*x2 - a[1]*y1 - a[2]*y2
            x2, x1, y2, y1 = x1, v, y1, o
            out[n] = o
        return out
import math
def coeffs(rate):
    f0, G, Q = 1681.974450955533, 3.999843853973347, 0.7071752369554196
    K = math.tan(math.pi * f0 / rate); Vh = 10 ** (G / 20); Vb = Vh ** 0.4996667741545416
    a0 = 1 + K / Q + K * K
    s1 = ([(Vh + Vb * K / Q + K * K) / a0, 2 * (K * K - Vh) / a0, (Vh - Vb * K / Q + K * K) / a0], [1, 2 * (K * K - 1) / a0, (1 - K / Q + K * K) / a0])
    f0, Q = 38.13547087602444, 0.5003270373238773
    K = math.tan(math.pi * f0 / rate)
    s2 = ([1, -2, 1], [1, 2 * (K * K - 1) / (1 + K / Q + K * K), (1 - K / Q + K * K) / (1 + K / Q + K * K)])
    return s1, s2
(b1, a1), (b2, a2) = coeffs(rate)
ms = sum(np.mean(biquad(biquad(x[:, c], b1, a1), b2, a2) ** 2) for c in range(ch)) if len(x) else 0.0
lufs = -0.691 + 10 * math.log10(ms) if ms > 1e-20 else float("-inf")
print(f"{secs:.4f} {lufs:.2f}")
PY
}

# ---------------------------------------------------------------- 0. the app

STEP="launch"
if [[ "${BUILD:-}" == 1 ]]; then
  log "building $APP"
  if api_up; then osascript -e 'quit app "Bitdepth"' >/dev/null 2>&1 || true; sleep 3; fi
  CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4} scripts/bundle-bitdepth-app.sh >/dev/null
fi
if api_up; then log "using the running app"; else log "launching $APP"; launch; fi
wait_ready 120
ORIG=$(val 's["folder"]')
log "the open project is $ORIG (reopened at the end)"
check "nothing is playing" 's["busy"] == ""'

# ---------------------------------------------------------------- 1. scratch project

STEP="scratch project"
log "new scratch project in $PROJ"
post "/api/project/new?dir=$(enc "$PROJ")"
check "the scratch project is open" "s['folder'] == '$PROJ'"
post "/api/mixer?track=main&volume=-96"
check "Main is silent before anything plays" 's["main_db"] <= -70'
post "/api/transport?metronome=off&loop=off&bpm=120"
post "/api/start?beat=0"
refuse "/api/transport?loop_len=inf" "number"
refuse "/api/start?beat=nan" "number"
refuse "/api/project/new?dir=$(enc "$PROJ")" "not empty"

# ---------------------------------------------------------------- 2. tracks

STEP="tracks"
log "tracks: every kind, rename, mute, solo, arm"
n0=$(val 'len(s["tracks"])')
post "/api/track?kind=audio";  AUD=$(val 's["selected"]')
post "/api/track?kind=midi";   MID=$(val 's["selected"]')
post "/api/track?kind=return"; RET=$(val 's["selected"]')
refuse "/api/track?kind=bogus" "kind must be"
check "three tracks added" "len(s['tracks']) == $n0 + 3"
check "the kinds" "track($AUD)['kind'] == 'audio' and track($MID)['kind'] == 'midi' and track($RET)['kind'] == 'return'"
check "returns stay last" "s['tracks'][-1]['id'] == $RET"
post "/api/rename?track=$AUD&name=Smoke%20Audio"
post "/api/rename?track=$MID&name=Smoke%20Keys"
check "renamed" "track($AUD)['name'] == 'Smoke Audio' and track($MID)['name'] == 'Smoke Keys'"
post "/api/mute?track=$AUD"
check "muted" "track($AUD)['mute']"
post "/api/mute?track=$AUD"
check "unmuted" "not track($AUD)['mute']"
post "/api/mixer?track=$AUD&solo=on"
check "soloed" "track($AUD)['solo']"
post "/api/mixer?track=$AUD&solo=off"
a0=$(val "track($AUD)['arm']")
post "/api/arm?track=$AUD"
check "arm toggles" "track($AUD)['arm'] != $a0"
post "/api/arm?track=$AUD"
post "/api/undo"
check "undo the arm" "track($AUD)['arm'] != $a0"
post "/api/redo"
check "redo the arm" "track($AUD)['arm'] == $a0"

# ---------------------------------------------------------------- 3. mixer

STEP="mixer"
log "mixer: volume, pan, sends, pre/post"
post "/api/mixer?track=$AUD&volume=-6&pan=0.5"
check "volume and pan" "near(track($AUD)['volume_db'], -6) and near(track($AUD)['pan'], 0.5)"
post "/api/mixer?track=$AUD&volume=40&pan=-9"
check "volume and pan clamp" "near(track($AUD)['volume_db'], 6) and near(track($AUD)['pan'], -1)"
refuse "/api/mixer?track=$AUD&volume=nan" "number"
check "a NaN volume never lands" "near(track($AUD)['volume_db'], 6)"
post "/api/mixer?track=$AUD&volume=0&pan=0"
post "/api/mixer?track=$AUD&send=$RET:-12"
check "a send" "near(track($AUD)['sends'].get('$RET', 99), -12)"
post "/api/mixer?track=$RET&pre=on"
check "the return is fed pre-fader" "track($RET)['pre']"
post "/api/mixer?track=$RET&pre=off"
check "and post-fader again" "not track($RET)['pre']"
post "/api/mixer?track=$AUD&send=$RET:-80"
check "a send below -70 is off" "'$RET' not in track($AUD)['sends']"
post "/api/mixer?track=$AUD&send=$RET:-12"

# ---------------------------------------------------------------- 4. MIDI and an instrument

STEP="midi"
log "MIDI clip, notes, the DLS instrument"
post "/api/midi?track=$MID&start=0&beats=4&notes=0:1:60:0.8,1:1:64,2:1:67,3:1:72:0.5"
MCLIP=$(val "clips($MID)[0]['id']")
check "a MIDI clip with four notes" "len(clips($MID)) == 1 and len(clip($MCLIP)['notes']) == 4 and near(clip($MCLIP)['length'], 2.0)"
post "/api/midi?clip=$MCLIP&notes=0:2:48,2:2:55"
check "notes replaced" "[n['key'] for n in clip($MCLIP)['notes']] == [48, 55]"
refuse "/api/midi?track=$AUD&start=0&beats=4" "MIDI tracks"
refuse "/api/midi?track=$MID&start=0&beats=nan" ""
refuse "/api/midi?clip=$MCLIP&notes=garbage" "bad note"
post "/api/plugin?track=$MID&add=$(enc 'au:aumu/dls /appl')"
check "the instrument is inserted" "len(track($MID)['inserts']) == 1 and track($MID)['inserts'][0]['plugin'] == 'au:aumu/dls /appl'"
refuse "/api/plugin?track=$MID&add=/no/such/plugin.vst3" "not installed"

# ---------------------------------------------------------------- 5. audio import

STEP="import"
log "audio import (44.1 kHz WAV, converted to the session rate)"
wav "$WORK/sine.wav" 4 44100 2 1000 -12
code=$(req POST "/api/import?track=$AUD&file=$(enc "$WORK/sine.wav")&beat=0")
[[ $code == 200 ]] || fail "import answered $code"
ACLIP=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["clip"])' "$WORK/body")
check "the clip is 4 s at beat 0" "near(clip($ACLIP)['length'], 4.0, 1e-3) and clip($ACLIP)['start'] == 0"
check "its audio is in the project" "clip($ACLIP)['file'].startswith('Samples/Imported/')"
f=$(val "clip($ACLIP)['file']"); [[ -f "$PROJ/$f" ]] || fail "the imported file $PROJ/$f is missing"
refuse "/api/import?track=$AUD&file=$(enc "$WORK/none.wav")" ""
printf 'not audio at all' > "$WORK/junk.wav"
refuse "/api/import?track=$AUD&file=$(enc "$WORK/junk.wav")" ""
refuse "/api/import?track=$RET&file=$(enc "$WORK/sine.wav")" "not an audio track"
wav "$WORK/click.wav" 0.005 48000 1 1000 -6
code=$(req POST "/api/import?track=$AUD&file=$(enc "$WORK/click.wav")&beat=30")
[[ $code == 200 ]] || fail "importing a 5 ms click answered $code"
CLICK=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["clip"])' "$WORK/body")
check "a clip shorter than 10 ms is kept" "clip($CLICK) is not None and clip($CLICK)['length'] > 0"
post "/api/clip?clip=$CLICK&op=trim&start=30&offset=0&length=1"
check "and trims within its file" "clip($CLICK) is not None and clip($CLICK)['length'] <= 0.0051"
post "/api/clip?clip=$CLICK&op=delete"
post "/api/import?track=new&file=$(enc "$WORK/sine.wav")&beat=16"
check "an import onto a new track named after the file" "any(t['name'] == 'sine' and t['kind'] == 'audio' for t in s['tracks'])"
SINE=$(val "[t['id'] for t in s['tracks'] if t['name'] == 'sine'][0]")

# ---------------------------------------------------------------- 6. plugins and automation

STEP="plugins"
log "a Bitdepth VST3 effect: insert, bypass, preset, automation"
FX=$(curl -sS "$API/api/plugins" | python3 -c '
import json, sys
ps = [p for p in json.load(sys.stdin) if p["bitdepth"] and p["format"] == "VST3"]
pick = [p for p in ps if p["name"] in ("Halo", "Meridian", "Contour", "Shiver")] or ps
print(pick[0]["id"] if pick else "")')
[[ -n "$FX" ]] || fail "no Bitdepth VST3 plugin is installed"
post "/api/plugin?track=$AUD&add=$(enc "$FX")"
UID_FX=$(val "track($AUD)['inserts'][-1]['uid']")
check "the effect is inserted" "track($AUD)['inserts'][-1]['plugin'] == '$FX' and not track($AUD)['inserts'][-1]['bypass']"
post "/api/plugin?uid=$UID_FX&op=bypass"
check "bypassed" "track($AUD)['inserts'][-1]['bypass']"
post "/api/plugin?uid=$UID_FX&op=bypass"
check "back in" "not track($AUD)['inserts'][-1]['bypass']"
post "/api/plugin?uid=$UID_FX&op=preset&index=1"
post "/api/project/save"
check "saved: the plugin's state is in the project" "len(track($AUD)['inserts'][-1]['state']) > 0 and not s['dirty']"
check "no plugin failed to load" "not (s['error'] or '').startswith('could not load a plugin')"

post "/api/automation?track=$AUD&param=volume&points=0:0,4:-12:0.5,8:0"
post "/api/automation?track=$AUD&param=pan&points=0:-1,8:1"
post "/api/automation?track=$AUD&param=send:$RET&points=0:-20,8:-6"
post "/api/automation?track=$AUD&param=plugin:$UID_FX:0&points=0:0.2,8:0.8"
check "four envelopes" "len(track($AUD)['automation']) == 4 and len(env($AUD, 'volume')['points']) == 3"
refuse "/api/automation?track=$AUD&param=bogus&points=0:1" "param"
refuse "/api/automation?track=$AUD&param=volume&points=0:nan" ""
post "/api/automation?track=$AUD&param=pan&points="
check "empty points clear an envelope" "env($AUD, 'pan') is None and len(track($AUD)['automation']) == 3"

# ---------------------------------------------------------------- 7. clip editing

STEP="clips"
log "clip ops: move, trim, split, duplicate, fade, crossfade, delete, undo/redo"
post "/api/clip?clip=$ACLIP&op=move&track=$SINE&start=0"
check "moved to the other audio track" "clip($ACLIP) in clips($SINE) and clips($AUD) == []"
post "/api/clip?clip=$ACLIP&op=move&track=$MID&start=0"
check "an audio clip does not move to a MIDI track" "clip($ACLIP) in clips($SINE)"
post "/api/clip?clip=$ACLIP&op=move&track=$AUD&start=2"
check "and back, at beat 2" "clip($ACLIP) in clips($AUD) and clip($ACLIP)['start'] == 2"
post "/api/clip?clip=$ACLIP&op=trim&start=2&offset=0.5&length=3"
check "trimmed" "near(clip($ACLIP)['offset'], 0.5) and near(clip($ACLIP)['length'], 3)"
post "/api/clip?clip=$ACLIP&op=trim&start=2&offset=0&length=99"
check "a trim stays within the file" "near(clip($ACLIP)['length'], 4.0, 1e-3)"
refuse "/api/clip?clip=$ACLIP&op=trim&start=2&offset=0&length=nan" ""
post "/api/clip?clip=$ACLIP&op=split&at=6"
check "split in two at beat 6" "len(clips($AUD)) == 2 and clips($AUD)[1]['start'] == 6 and near(clips($AUD)[0]['length'] + clips($AUD)[1]['length'], 4.0, 1e-3)"
RIGHT=$(val "clips($AUD)[1]['id']")
post "/api/clip?clip=$ACLIP&op=crossfade"
check "crossfaded into the next clip" "clip($ACLIP)['fade_out'] > 0 and clip($RIGHT)['fade_in'] > 0 and clip($RIGHT)['start'] < 6"
post "/api/undo"
check "undo the crossfade" "clip($ACLIP)['fade_out'] == 0 and clip($RIGHT)['start'] == 6"
refuse "/api/clip?clip=$RIGHT&op=crossfade" "follows"
post "/api/clip?clip=$RIGHT&op=duplicate"
check "duplicated after itself" "len(clips($AUD)) == 3 and clips($AUD)[2]['start'] == 10"
DUP=$(val "clips($AUD)[2]['id']")
post "/api/clip?clip=$DUP&op=fade&in=0.1&out=0.5"
check "fades" "near(clip($DUP)['fade_in'], 0.1) and near(clip($DUP)['fade_out'], 0.5)"
post "/api/clip?clip=$DUP&op=fade&in=50&out=50"
check "fades fit the clip" "clip($DUP)['fade_in'] + clip($DUP)['fade_out'] <= clip($DUP)['length'] + 1e-9"
post "/api/clip?clip=$DUP&op=delete"
check "deleted" "clip($DUP) is None and len(clips($AUD)) == 2"
post "/api/undo"
check "undo the delete" "clip($DUP) is not None"
post "/api/redo"
check "redo the delete" "clip($DUP) is None"
refuse "/api/clip?clip=$ACLIP&op=explode" "op must be"

# ---------------------------------------------------------------- 8. meters while playing

STEP="meters"
log "meters while a MIDI clip plays (Main silent)"
check "Main is still silent" 's["main_db"] <= -70'
post "/api/transport?loop=on&loop_start=0&loop_len=4"
post "/api/play"
check "playing" 's["busy"] == "playing"'
sleep 1.5
curl -sS "$API/api/meters" > /dev/null
sleep 0.5
curl -sS "$API/api/meters" > "$WORK/meters.json"
post "/api/stop"
python3 - "$WORK/meters.json" "$MID" <<'PY' || fail "the MIDI track's meter should read while Main is silent: $(cat "$WORK/meters.json")"
import json, sys
m = json.load(open(sys.argv[1]))
assert m["tracks"][sys.argv[2]] > 1e-4, "MIDI track meter"
assert m["main"] < 1e-6, "Main must be silent"
PY
check "stopped" 's["busy"] == ""'
STEP="capture while playing"
CAP_OUT=$(val '([p["name"] for p in s["io"]["outputs"] if not set(p["channels"]) & set(s["io"]["main"])] or [""])[0]')
CAP_IN=$(val 's["io"]["inputs"][0]["name"] if s["io"]["inputs"] else ""')
post "/api/play"
refuse "/api/capture?kind=ir&out=$(enc "$CAP_OUT")&in=$(enc "$CAP_IN")&level=-60&name=smoke" "stop playback"
post "/api/stop"
post "/api/transport?loop=off"

# ---------------------------------------------------------------- 9. export

STEP="export"
log "export: mixdown and stems"
refuse "/api/export?range=song&main=off&stems=off" "nothing to export"
refuse "/api/export?range=4:inf" ""
TIMEOUT=300 req POST "/api/export?range=song&main=on&stems=on&format=24&folder=$(enc "$WORK/Exports")" > "$WORK/code"
[[ $(cat "$WORK/code") == 200 ]] || fail "export answered $(cat "$WORK/code")"
cp "$WORK/body" "$WORK/export.json"
check "export leaves the transport idle" 's["busy"] == ""'
TRACKS_N=$(val 'len(s["tracks"])')
python3 - "$WORK/export.json" "$TRACKS_N" <<'PY' || fail "export files: $(cat "$WORK/export.json")"
import json, os, sys
o = json.load(open(sys.argv[1]))
files = o["files"]
assert len(files) == 1 + int(sys.argv[2]), f"{len(files)} files for main + {sys.argv[2]} stems"
for f in files: assert os.path.getsize(f) > 44, f
assert o["loudness"] is not None and o["loudness"]["integrated_lufs"] is None, "Main is silent, so its loudness is null"
PY
# The song ends with the last clip: the "sine" track's 4 s clip at beat 16 (8 s at 120 BPM) → 12 s, plus a tail ≤ 10 s.
MAIN=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["files"][0])' "$WORK/export.json")
read -r secs lufs < <(wavinfo "$MAIN")
python3 -c "import sys; s=float('$secs'); sys.exit(0 if 12 <= s <= 22.01 else 1)" || fail "the mixdown is $secs s, expected 12-22"
[[ "$lufs" == "-inf" ]] || fail "Main is at -96 dB, so the mixdown should be silent (got $lufs LUFS)"
STEM=$(python3 -c 'import json,sys; print([f for f in json.load(open(sys.argv[1]))["files"] if f.endswith(" - sine.wav")][0])' "$WORK/export.json")
read -r ssecs slufs < <(wavinfo "$STEM")
# 4 s of a -12 dBFS 1 kHz stereo sine (-12.0 LUFS while it plays: K-weighting and its
# -0.691 offset cancel at 1 kHz), averaged over the stem's length.
python3 -c "
import math,sys; s,l=float('$ssecs'),float('$slufs'); expect=-12.0+10*math.log10(4.0/s)
sys.exit(0 if abs(s-float('$secs'))<1e-3 and abs(l-expect)<0.5 else 1)" || fail "the sine stem is $ssecs s at $slufs LUFS (expected $(python3 -c "import math; print(round(-12.0+10*math.log10(4.0/float('$ssecs')),2))"))"
log "  mixdown ${secs}s (silent), sine stem ${slufs} LUFS"

STEP="empty export"
post "/api/project/save"
post "/api/project/new?dir=$(enc "$WORK/Empty")"
post "/api/mixer?track=main&volume=-96"
refuse "/api/export?range=song" "nothing to export"
post "/api/project/open?dir=$(enc "$PROJ")"
check "back in the scratch project" "s['folder'] == '$PROJ' and s['main_db'] <= -70"
check "undo history does not cross projects" 's["undo"] is None'

# ---------------------------------------------------------------- 10. bounce and freeze

STEP="bounce"
log "bounce in place, freeze and unfreeze"
before=$(val "len(track($AUD)['clips'])")
TIMEOUT=300 post "/api/bounce?track=$AUD"
check "bounced: one clip, no plugins, no plugin automation" "len(clips($AUD)) == 1 and clips($AUD)[0]['name'].endswith('(bounced)') and track($AUD)['inserts'] == [] and all(not e['param'].startswith('plugin') if isinstance(e['param'], str) else 'plugin' not in e['param'] for e in track($AUD)['automation'])"
f=$(val "clips($AUD)[0]['file']"); [[ -f "$PROJ/$f" ]] || fail "the bounce $f is missing"
post "/api/undo"
check "undo the bounce" "len(clips($AUD)) == $before and len(track($AUD)['inserts']) == 1"
TIMEOUT=300 post "/api/bounce?track=$MID"
check "a MIDI bounce makes a new audio track and mutes the original" "track($MID)['mute'] and any(t['name'] == 'Smoke Keys (bounced)' and t['kind'] == 'audio' and len(t['clips']) == 1 for t in s['tracks'])"
post "/api/undo"
refuse "/api/bounce?track=$RET" "return"
STEP="freeze"
TIMEOUT=300 post "/api/freeze?track=$MID&on=on"
check "frozen" "track($MID)['frozen'] is not None"
f=$(val "track($MID)['frozen']"); [[ -f "$PROJ/$f" ]] || fail "the freeze $f is missing"
refuse "/api/plugin?track=$MID&add=$(enc "$FX")" "frozen"
refuse "/api/midi?clip=$MCLIP&notes=0:1:60" "frozen"
post "/api/freeze?track=$MID&on=off"
check "unfrozen" "track($MID).get('frozen') is None"

# ---------------------------------------------------------------- 11. record, and what it refuses

STEP="record"
log "record a moment (Main silent), export while recording is refused"
for t in $(val '" ".join(str(t["id"]) for t in s["tracks"] if t["arm"])'); do post "/api/arm?track=$t"; done
post "/api/arm?track=$SINE"
post "/api/mixer?track=$SINE&monitor=off"
post "/api/start?beat=40"
post "/api/record"
check "recording" "s['busy'] == 'recording' and $SINE in s['recording_tracks']"
refuse "/api/export?range=song" "already recording"
refuse "/api/play" "already"
refuse "/api/undo" "nothing to undo"
sleep 1
post "/api/stop"
check "the take is a clip at beat 40" "s['busy'] == '' and any(c['start'] == 40 and c['name'].startswith('Take') for c in clips($SINE))"
post "/api/arm?track=$SINE"
post "/api/start?beat=0"

# ---------------------------------------------------------------- 12. capture

STEP="capture"
log "hardware capture: start and cancel at once (-60 dBFS, on $CAP_OUT)"
if [[ -n "$CAP_OUT" && -n "$CAP_IN" ]]; then
  post "/api/capture?kind=ir&out=$(enc "$CAP_OUT")&in=$(enc "$CAP_IN")&level=-60&name=smoke"
  code=$(req POST "/api/export?range=0:4&folder=$(enc "$WORK/Exports2")")
  post "/api/capture?op=cancel"
  [[ $code == 409 ]] || fail "an export during a capture should be refused, answered $code"
  check "the capture is cancelled" 's["busy"] == ""'
  curl -sS "$API/api/capture" | python3 -c 'import json,sys; c=json.load(sys.stdin); sys.exit(0 if not c["running"] and not c["analysing"] and not c["saved"] else 1)' || fail "capture state after cancel"
  refuse "/api/capture?kind=ir&out=nope&in=$(enc "$CAP_IN")&level=-60" "no output port"
  refuse "/api/capture?kind=ir&out=$(enc "$CAP_OUT")&in=$(enc "$CAP_IN")&level=3" "send level"
else
  echo "  (skipped: no output port apart from Main's)"
fi

# ---------------------------------------------------------------- 13. delete a track with plugins and automation

STEP="delete track"
log "delete a track with plugins, sends and automation; undo brings it all back"
post "/api/delete?track=$AUD"
check "deleted" "$AUD not in T"
post "/api/undo"
check "restored with its plugin and automation" "$AUD in T and len(track($AUD)['inserts']) == 1 and len(track($AUD)['automation']) == 3"
post "/api/delete?track=$RET"
check "deleting a return drops the sends to it" "all('$RET' not in t['sends'] for t in s['tracks'])"
post "/api/undo"
check "and undo puts them back" "'$RET' in track($AUD)['sends']"

# ---------------------------------------------------------------- 14. save, save as, reopen

STEP="save"
log "save, save as, reopen"
post "/api/project/save"
check "saved" 'not s["dirty"]'
[[ -f "$PROJ/session.json" ]] || fail "no session.json"
ls "$PROJ/Backup/"session\ \[*\].json >/dev/null 2>&1 || fail "no rolling backup"
SIG=$(val "[(t['id'], t['name'], len(t['clips']), len(t['inserts']), len(t['automation'])) for t in s['tracks']]")
post "/api/project/save-as?dir=$(enc "$WORK/SmokeB")"
check "working in the copy" "s['folder'] == '$WORK/SmokeB' and not s['dirty']"
python3 - "$WORK/SmokeB" <<'PY' || fail "save as did not copy every clip's audio"
import json, os, sys
d = sys.argv[1]
s = json.load(open(os.path.join(d, "session.json")))
missing = [c["file"] for t in s["tracks"] for c in t["clips"] if c["file"] and not os.path.isfile(os.path.join(d, c["file"]))]
assert not missing, missing
PY
refuse "/api/project/save-as?dir=$(enc "$PROJ")" "not empty"
post "/api/rename?track=$MID&name=Only%20in%20B"
post "/api/project/save"
post "/api/project/open?dir=$(enc "$PROJ")"
check "reopened as saved" "[(t['id'], t['name'], len(t['clips']), len(t['inserts']), len(t['automation'])) for t in s['tracks']] == $SIG"
check "reopened, Main still silent" 's["main_db"] <= -70'
refuse "/api/project/open?dir=$(enc "$WORK/nowhere")" "not a Bitdepth project"

# ---------------------------------------------------------------- 15. robustness: bad projects

STEP="corrupt project"
log "a corrupt session.json and a missing plugin"
mkdir -p "$WORK/Corrupt" && printf '{"next": 3, "tracks": [ {"id": 1, "kin' > "$WORK/Corrupt/session.json"
refuse "/api/project/open?dir=$(enc "$WORK/Corrupt")" "session.json"
check "still in the scratch project" "s['folder'] == '$PROJ'"
python3 - "$PROJ/session.json" "$WORK/Missing" <<'PY'
import json, os, sys
s = json.load(open(sys.argv[1]))
for t in s["tracks"]:
    t["clips"] = [c for c in t["clips"] if not c["file"]]
    t.pop("frozen", None)
s["main_db"] = -70.0
s["tracks"][0]["inserts"].append({"uid": 9000, "plugin": "/Library/Audio/Plug-Ins/VST3/NoSuchPlugin.vst3", "name": "Ghost", "vendor": "Nobody", "bypass": False, "state": [1, 2, 3]})
s["tracks"][0]["automation"].append({"param": {"plugin": {"insert": 9000, "index": 0}}, "points": [{"beat": 0, "value": 0.5, "curve": 0}], "enabled": True})
os.makedirs(sys.argv[2])
json.dump(s, open(os.path.join(sys.argv[2], "session.json"), "w"))
PY
post "/api/project/open?dir=$(enc "$WORK/Missing")"
check "a project with a missing plugin opens and says so" "s['folder'] == '$WORK/Missing' and 'Ghost' in (s['error'] or '')"
check "the missing plugin stays in the project" "any(i['uid'] == 9000 for t in s['tracks'] for i in t['inserts'])"
post "/api/project/save"
grep -q NoSuchPlugin "$WORK/Missing/session.json" || fail "saving dropped the missing plugin"
post "/api/project/open?dir=$(enc "$PROJ")"

# ---------------------------------------------------------------- 16. huge import

if [[ "${QUICK:-}" != 1 ]]; then
  STEP="huge import"
  log "a huge import (20 min stereo at 48 kHz) stays responsive"
  wav "$WORK/huge.wav" 1200 48000 2 220 -20
  ( TIMEOUT=600 req POST "/api/import?track=new&file=$(enc "$WORK/huge.wav")&beat=0" > "$WORK/huge.code"; cp "$WORK/body" "$WORK/huge.body" ) &
  imp=$!
  sleep 1
  t0=$(python3 -c 'import time; print(time.time())')
  curl -sS -m 5 "$API/api/state" > /dev/null || fail "the API stopped answering during a huge import"
  python3 -c "import time,sys; sys.exit(0 if time.time()-$t0 < 2 else 1)" || fail "/api/state took over 2 s during a huge import"
  wait $imp
  [[ $(cat "$WORK/huge.code") == 200 ]] || fail "huge import answered $(cat "$WORK/huge.code"): $(cat "$WORK/huge.body")"
  HUGE=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["clip"])' "$WORK/huge.body")
  check "the huge clip is 20 minutes" "near(clip($HUGE)['length'], 1200, 0.01)"
  post "/api/undo"
  rm -f "$WORK/huge.wav"
fi

# ---------------------------------------------------------------- 17. crash recovery, corrupt project at launch

if [[ "${QUICK:-}" != 1 ]]; then
  STEP="recovery"
  log "crash recovery after kill -9"
  post "/api/project/save"
  post "/api/rename?track=$MID&name=Unsaved%20Edit"
  for _ in $(seq 40); do [[ -f "$PROJ/.recovery.json" ]] && break; sleep 0.25; done
  [[ -f "$PROJ/.recovery.json" ]] || fail "no recovery journal 10 s after an unsaved edit"
  pid=$(app_pid); [[ -n "$pid" ]] || fail "cannot find the app's process (is it $APP?)"
  kill -9 "$pid"
  while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
  launch
  check "the crashed project reopens and offers its unsaved work" "s['folder'] == '$PROJ' and s['recovery']"
  check "Main is silent in the reopened project" 's["main_db"] <= -70'
  post "/api/project/recover?on=yes"
  check "the unsaved edit is back" "track($MID)['name'] == 'Unsaved Edit' and s['dirty']"
  post "/api/project/save"

  STEP="corrupt at launch"
  log "a corrupt session.json in the project opened at launch"
  printf 'garbage{' > "$PROJ/session.json"
  pid=$(app_pid)
  osascript -e 'quit app "Bitdepth"' >/dev/null 2>&1 || true
  for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
  kill -9 "$pid" 2>/dev/null || true
  while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
  launch
  check "the app still launches, says why, and does not stay in the broken project" "s['folder'] != '$PROJ' and 'session.json' in (s['error'] or '')"
  grep -q 'garbage{' "$PROJ/session.json" || fail "the corrupt file was overwritten (the user could not repair it)"
  if [[ "$(val 's["folder"]')" != "$ORIG" ]]; then post "/api/mixer?track=main&volume=-96"; fi
fi

STEP="done"
check "no render or capture is left running" 's["busy"] == ""'
