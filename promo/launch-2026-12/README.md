# Bloom launch clip (December 2026), for approval

| File | What |
| --- | --- |
| `bloom-launch-9x16.mp4` | 1080×1920, 60 fps, 20 s: Instagram Reels, TikTok |
| `bloom-launch-16x9.mp4` | 1920×1080, 60 fps, 20 s: YouTube, KVR |
| `bloom-launch-*-poster.png` | the frame at 11 s of each cut |
| `bloom-launch-audio.wav` | the soundtrack: Bloom's export of the session, 48 kHz float |

H.264 High (yuv420p, BT.709, CRF 16) and AAC-LC 256 kb/s, `+faststart`.
The soundtrack measures −14.1 LUFS integrated, −0.9 dBTP.

Bloom's real window (top bar, the 3D room with the Mix Desk, the mixer
bar), drawn frame by frame from the project that made the audio: Timber
drums, Alnico bass, Chime keys and a Vault return, all written as MIDI in
`scripts/promo/launch_session.py`. There is no sampled or third-party
audio. The last 2 s are the end card "Bloom / Early Access — $19 /
bitdepth.audio". `scripts/promo/launch-clip.sh` makes all of it again.

Not for main: the media live only on this branch for review.
