#!/usr/bin/env python3
"""Make the launch clip's session in a running headless Bloom and export it.

    launch_session.py PORT EXPORT_DIR

Bloom (`bitdepth open --headless --no-audio --project DIR`) must already
answer on PORT with Timber, Alnico, Chime and Vault installed. The session:
120 BPM, 9 bars of A minor and a last hit on beat 36 (18 s) that rings
under the end card. Timber plays the groove, Alnico (as a 4-string bass)
the bass from bar 3, Chime the chords, and a Vault return the room. The
export is 0:40 beats (20 s), Main and stems, 32-bit float.

All the music is written here: there is no sampled or copyrighted audio.
"""

import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

PORT = int(sys.argv[1])
EXPORT = sys.argv[2]


def call(method, path, **query):
    url = f"http://127.0.0.1:{PORT}{path}"
    if query:
        url += "?" + urllib.parse.urlencode(query, safe=":,")
    for _ in range(200):
        req = urllib.request.Request(url, method=method, data=b"" if method == "POST" else None)
        try:
            with urllib.request.urlopen(req, timeout=600) as r:
                body = r.read().decode()
                return json.loads(body) if body.strip().startswith(("{", "[")) else body
        except urllib.error.HTTPError as e:
            body = e.read().decode()
            # An edit reaches the engine at the next poll; until then a
            # render is refused with "still loading".
            if e.code == 409 and "still loading" in body:
                time.sleep(0.1)
                continue
            sys.exit(f"{method} {url} answered {e.code}: {body}")
    sys.exit(f"{method} {url}: still loading after 20 s")


def new_track(kind, name):
    track = call("POST", "/api/track", kind=kind)["selected"]
    call("POST", "/api/rename", track=track, name=name)
    return track


def add_plugin(track, word):
    installed = call("GET", "/api/plugins")
    ids = [p["id"] for p in installed if word.lower() in json.dumps(p).lower() and "clap" in json.dumps(p).lower()]
    ids = ids or [p["id"] for p in installed if word.lower() in json.dumps(p).lower()]
    if not ids:
        sys.exit(f"no {word} among the installed plugins: {installed}")
    call("POST", "/api/plugin", track=track, add=ids[0])
    state = call("GET", "/api/state")
    t = next(t for t in state["tracks"] if t["id"] == track)
    return t["inserts"][-1]["uid"]


def set_param(uid, name, value):
    view = call("GET", "/api/plugin", uid=uid)
    for i, p in enumerate(view["params"]):
        if p.get("name", "").lower() == name.lower():
            call("POST", "/api/plugin", uid=uid, op="param", index=i, value=value)
            return
    sys.exit(f"plugin {uid} has no {name}: {[p.get('name') for p in view['params']]}")


def notes(seq):
    return ",".join(f"{b:g}:{l:g}:{k}:{v:.2f}" for b, l, k, v in seq)


# --- the drums (Timber, General MIDI keys) -----------------------------------
KICK, SNARE, HAT, OPEN, CRASH, TOM_HI, TOM_MID, TOM_LO = 36, 38, 42, 46, 49, 48, 45, 41
drums = []
for bar in range(9):
    o = bar * 4
    if bar == 0:
        drums += [(o, 0.5, KICK, 0.9)]
        drums += [(o + i * 0.5, 0.25, HAT, 0.35 + 0.15 * (i % 2 == 0)) for i in range(8)]
        continue
    if bar == 1:
        drums += [(o, 0.5, KICK, 0.9), (o + 2, 0.5, KICK, 0.85), (o + 3.5, 0.25, SNARE, 0.45)]
        drums += [(o + i * 0.5, 0.25, HAT, 0.4 + 0.2 * (i % 2 == 0)) for i in range(8)]
        continue
    drums += [(o, 0.5, KICK, 0.95), (o + 1.5, 0.25, KICK, 0.7), (o + 2, 0.5, KICK, 0.9)]
    drums += [(o + 1, 0.5, SNARE, 0.9), (o + 3, 0.5, SNARE, 0.92)]
    if bar == 8:
        # The fill into the last hit.
        drums += [(o + i * 0.5, 0.25, HAT, 0.5) for i in range(4)]
        drums += [(o + 2 + i * 0.25, 0.25, k, 0.6 + 0.05 * i)
                  for i, k in enumerate([SNARE, SNARE, TOM_HI, TOM_HI, TOM_MID, TOM_MID, TOM_LO, TOM_LO])]
        continue
    if bar == 2:
        drums += [(o, 1.0, CRASH, 0.8)]
    for i in range(8):
        if i == 7 and bar % 2 == 1:
            drums += [(o + 3.5, 0.5, OPEN, 0.55)]
        else:
            drums += [(o + i * 0.5, 0.25, HAT, 0.45 + 0.25 * (i % 2 == 0))]
drums += [(36, 2.0, KICK, 1.0), (36, 4.0, CRASH, 1.0)]

# --- the harmony: Am F C G | Am F C G | E, then Am --------------------------
# Roots as MIDI keys (bass, an octave below the 4-string's open E is E1=28).
ROOTS = [33, 29, 36, 31, 33, 29, 36, 31, 28]
CHORDS = [
    [57, 60, 64, 69], [57, 60, 65, 69], [55, 60, 64, 67], [55, 59, 62, 67],
    [57, 60, 64, 69], [57, 60, 65, 69], [55, 60, 64, 67], [55, 59, 62, 67],
    [56, 59, 64, 68],
]

bass = []
for bar in range(2, 9):
    o, r = bar * 4, ROOTS[bar]
    # Eighths on the root with an octave lift and a passing fifth.
    pattern = [(0, r, 0.95), (0.5, r, 0.6), (1, r + 12, 0.8), (1.5, r, 0.6),
               (2, r, 0.9), (2.5, r + 7, 0.7), (3, r + 12, 0.8), (3.5, r + 10 if bar % 2 else r + 7, 0.65)]
    bass += [(o + b, 0.45, k, v) for b, k, v in pattern]
bass += [(36, 3.5, 33, 1.0)]

keys = []
for bar, chord in enumerate(CHORDS):
    o = bar * 4
    if bar < 4:
        keys += [(o, 3.9, k, 0.55) for k in chord]
    else:
        # Pushed stabs once the groove is in, the top voice a little louder.
        for b, l in [(0, 1.4), (1.5, 1.0), (2.75, 1.2)]:
            keys += [(o + b, l, k, 0.6 + 0.12 * (k == chord[-1])) for k in chord]
keys += [(36, 4.0, k, 0.7) for k in [57, 60, 64, 69, 72]]

call("POST", "/api/transport", bpm=120, metronome="off", loop="off")
# The default template's two returns: the first becomes the room, the
# second goes.
returns = [t["id"] for t in call("GET", "/api/state")["tracks"] if t["kind"] == "return"]
verb = returns[0]
call("POST", "/api/rename", track=verb, name="Room")
for extra in returns[1:]:
    call("POST", "/api/delete", track=extra)
v_uid = add_plugin(verb, "Vault")
drum = new_track("midi", "Drums")
add_plugin(drum, "Timber")
bas = new_track("midi", "Bass")
b_uid = add_plugin(bas, "Alnico")
set_param(b_uid, "instrument", 0.5)  # BASS 4
set_param(b_uid, "attack", 1.0)  # FINGER
set_param(b_uid, "position", 0.0)  # NECK
set_param(b_uid, "output", (-4 + 24) / 36)  # -4 dB: its fader is up front
key = new_track("midi", "Keys")
k_uid = add_plugin(key, "Chime")
set_param(k_uid, "output", (2 + 24) / 48)  # +2 dB

call("POST", "/api/midi", track=drum, start=0, beats=40, notes=notes(drums))
call("POST", "/api/midi", track=bas, start=8, beats=32, notes=notes([(b - 8, l, k, v) for b, l, k, v in bass]))
call("POST", "/api/midi", track=key, start=0, beats=40, notes=notes(keys))

# The room lays each track out by its pan (left to right) and level (back
# to front), so the mix is also the picture: the bass forward left, the
# drums centre, the keys right, the reverb's tower behind the kit (its
# fader low, Vault's output high: -6 dB between them, all wet).
call("POST", "/api/mixer", track=drum, volume=-6, pan=0)
call("POST", "/api/mixer", track=bas, volume=3, pan=-0.25)
call("POST", "/api/mixer", track=key, volume=-8, pan=0.4)
call("POST", "/api/mixer", track=verb, volume=-26, pan=0)
set_param(v_uid, "mix", 1.0)
set_param(v_uid, "output", (20 + 24) / 48)  # +20 dB
call("POST", "/api/mixer", track=drum, send=f"{verb}:-18")
call("POST", "/api/mixer", track=key, send=f"{verb}:-8")
call("POST", "/api/mixer", track="main", limiter="on", ceiling=-1)
call("POST", "/api/select", track=drum)
call("POST", "/api/project/save")

out = call("POST", "/api/export", range="0:40", main="on", stems="on", format="32f", folder=EXPORT)
print(json.dumps(out, indent=1))
