# Bloom for Windows and Linux: the Gumroad product update

The text below is for the update on the Bloom product page
(https://ryanbahan.gumroad.com/l/bloom) and the email Gumroad sends to
buyers. The files it names come from `.github/workflows/bloom-dist.yml`
(run by hand; its artifacts `bloom-windows` and `bloom-linux` hold them).
Nothing here has been posted.

---

## Bloom now runs on Windows and Linux

Bloom is no longer Mac only. Your purchase now includes Windows and Linux
downloads, with the Bitdepth plugins inside (VST3 and CLAP). Pick
the one for your computer on the download page:

- **Windows:** `Bloom-<version>-windows-x86_64.zip`
- **Linux:** `Bloom-<version>-linux-x86_64.tar.gz`
- **Mac:** the app, as before

### What you need

**Windows**
- Windows 10 or 11, 64-bit (x64)
- A sound card or audio interface (any Windows audio device works)
- A graphics driver with DirectX 12 or Vulkan (any recent one)
- Nothing else to install (no Visual C++ runtime needed)

**Linux**
- A 64-bit (x86_64) distribution from 2022 or later: glibc 2.35 or newer
  (Ubuntu 22.04, Debian 12, Fedora 36 and later). Check yours with
  `ldd --version`.
- Sound through ALSA; on PulseAudio or PipeWire, its ALSA plugin
  (`pipewire-alsa` or `libasound2-plugins`), which desktops install
- X11 or Wayland, and a graphics driver with Vulkan or OpenGL (Mesa or your
  GPU vendor's)

### Install on Windows

1. Unzip the download anywhere you like (for example your Documents folder).
2. Open the `Bloom-<version>` folder and double-click `Bloom.exe`.
3. Windows may say "Windows protected your PC". This version is not yet
   signed with a Microsoft-recognised certificate, so Windows does not know
   it. Click **More info**, then **Run anyway**. You only do this once.

The first time Bloom starts it installs the Bitdepth plugins (VST3 and
CLAP) into your user plugin folders, so your other DAWs find them too.

### Install on Linux

1. Unpack it: `tar -xzf Bloom-<version>-linux-x86_64.tar.gz`
2. Start it: `./Bloom-<version>/bloom`
3. To have Bloom in your app launcher, run `./install-launcher.sh` once
   from that folder.

The first time Bloom starts it installs the Bitdepth plugins into
`~/.vst3` and `~/.clap`, so your other DAWs find them too.

### What is different from the Mac version (for now)

- **Updates:** Bloom on Windows and Linux does not update itself. When a
  new version comes out, download it from this page and replace the old
  folder. Your projects and settings stay where they are.
- **Plugin windows on Linux:** plugins load, play and can be automated,
  and you set them from Bloom's own controls, but a plugin's own editor
  window does not open on Linux yet. On Windows it does.
- **No menu bar:** Windows and Linux have no File/Edit/Track menu yet;
  the same commands are on Bloom's keyboard shortcuts and its own controls.
- **Recording and MIDI keyboards** work through your system's audio and
  MIDI, but they have had less testing on Windows and Linux than on the
  Mac. If something does not work, reply to this email and tell me what
  you are using.

Thank you for buying Bloom.

---

## Before sending (for the owner)

- [ ] Which plugins ship: the workflow builds the stave-plugins branch it is
      given (default `bloom-open-source`: 26 plugins). The Mac app carries 28,
      built from the laptop's stave-plugins working tree; Alnico and Fracture
      are on no pushed branch with the others, so they are not in the
      Windows and Linux downloads until they are merged and pushed (then
      dispatch with that branch). Say so in the update if they are listed
      on the product page.
- [ ] Dispatch `bloom-dist` (Actions → bloom-dist → Run workflow) and wait
      for both jobs to pass. Each job's last check runs Bloom's headless
      tests against the packaged program, including the shipped plugins
      being installed, found and hosted.
- [ ] Download the `bloom-windows` and `bloom-linux` artifacts. GitHub
      wraps each in its own zip: unzip once to get the file to upload.
- [ ] Check the Linux job's log for the line "the shipped binaries need
      glibc X or newer". If X is not 2.35, change the number above.
- [ ] Upload both files to the Bloom product on Gumroad (Edit product →
      Content → add file), next to the Mac download.
- [ ] Post this text as a Gumroad update to existing customers.
- [ ] Later, to remove the SmartScreen step: buy a code-signing certificate
      (an OV certificate on a hardware token, or Azure Trusted Signing),
      and set `STAVE_WIN_SIGN_CERT` / `STAVE_WIN_SIGN_PASSWORD` where the
      Windows zip is built; `scripts/ship/windows-zip.sh` and
      `scripts/ship/bitdepth-plugins.sh` then sign Bloom and every plugin.
      SmartScreen still warns until the certificate has built a reputation.
