# Shipping Bitdepth

How a Bitdepth release is built, packaged, signed, notarized and
published, and where licensing plugs in. The build and packaging
scripts under `scripts/ship/` take `--dry-run`, which prints each step
without running it (`audit.sh` and `keychain.sh` only read and make).

## What exists

| Piece | Where |
| --- | --- |
| Release app build: Info.plist, icon, symbols kept | `scripts/ship/build-release.sh` |
| Installer DMG: Applications link, dark background | `scripts/ship/dmg.sh` |
| Appcast entry: size and SHA-256 of the DMG | `scripts/ship/appcast.sh` (runs `bitdepth-appcast`) |
| Icon and DMG background, drawn in code | `scripts/ship/art.swift` |
| DMG window layout, written without Finder | `scripts/ship/dsstore.swift` |
| In-app updates | `crates/bitdepth-update`, `tools/bitdepth-daw/src/update.rs` |
| Crash reports (opt-in) | `tools/bitdepth-daw/src/crash.rs` |
| About window: version and `git describe` | `tools/bitdepth-daw/src/about.rs`, `tools/bitdepth-daw/build.rs` |
| Signing, notarization and the plugins installer | `scripts/ship/mac-ship.sh`, `keychain.sh`, `plugins-pkg.sh`, `ci/ship.yaml` |
| What a download really is | `scripts/ship/audit.sh` |

The version is `version` in `tools/bitdepth-daw/Cargo.toml`. It becomes
`CFBundleShortVersionString` and the DMG's name. `CFBundleVersion` is the
commit count (`git rev-list --count HEAD`), so it only goes up.

## Release checklist

1. **Version.** Bump `version` in `tools/bitdepth-daw/Cargo.toml`. Use
   `0.3.0` or `0.3.0-beta.1`; pre-releases sort before their release.
2. **Gates.** Run every step of the usual gates: `cargo test`,
   `cargo clippy -- -D warnings` and `scripts/check-file-sizes.sh`.
3. **Build.**
   `scripts/ship/build-release.sh --appcast https://<host>/appcast.json`
   writes `build/Bloom.app`. The appcast URL goes into Info.plist as
   `BitdepthAppcastURL`. Every copy built from this release reads that
   feed, so pick the URL once and keep it.
4. **Sign the app.** See [Sign and notarize](#sign-and-notarize).
   `build-release.sh` alone signs it ad hoc.
5. **Package.** `scripts/ship/dmg.sh` writes `build/Bitdepth-<version>.dmg`.
6. **Sign and notarize the DMG.** See [Sign and notarize](#sign-and-notarize),
   then run `scripts/ship/audit.sh` on it ([What the downloads are](#what-the-downloads-are)).
7. **Try it.** Open the DMG on a Mac that has never run Bitdepth. Check
   that the window shows the background with the app on the left and
   Applications on the right. Drag the app across, launch it, and confirm
   it opens without a Gatekeeper warning (once it is signed). ☰ → About
   Bitdepth should show the version and build.
8. **Publish the DMG.** Upload it where it will live for good. The
   appcast pins its size and SHA-256, so never replace a published DMG;
   ship a new version instead.
9. **Appcast.** Fetch the published appcast to `build/ship/appcast.json`
   so earlier releases stay listed. Then run
   `scripts/ship/appcast.sh --url https://<host>/Bitdepth-<version>.dmg --notes notes.txt`,
   sign the appcast once signing exists ([Appcast signing](#appcast-signing)),
   and upload it to the URL from step 3.
10. **Check the update.** Start the previous release and choose
    ☰ → Check for updates…. It should offer the new version, install it
    when you quit, and reopen at the new version when you choose
    "Restart now".

## How updates work

- **When.** The app checks at launch and then at most once a day. The
  "Check for updates daily" switch in Settings turns this off; ☰ → Check
  for updates… always works. State is kept in
  `~/Library/Application Support/Bitdepth/update.json`.
- **What is offered.** The newest release in the appcast that is later
  than the running version and that runs on this Mac (`minimum_macos`). A
  skipped version is not offered again, but later ones are.
- **Download checks.** The DMG must match the appcast's `size` and
  `sha256`. The app inside must have bundle id `audio.bitdepth.bloom`
  and the version the appcast promised. It must also pass
  `codesign --verify --deep --strict` and `spctl --assess --type execute`
  (Gatekeeper).
- **Install.** The new app is staged next to the installed one, in a
  hidden folder, so the swap stays on one volume. When Bitdepth quits,
  `renamex_np(RENAME_SWAP)` exchanges the two in one step and the old app
  is deleted. "Restart now" quits and reopens the new app.
- **Network.** Downloads go through `/usr/bin/curl`, so the system's TLS
  and proxy settings apply. Only HTTPS is fetched, except from localhost.
- **Development builds.** A build without `BitdepthAppcastURL` does not
  update. A copy started outside `Bloom.app` can check but cannot
  install. Set `BITDEPTH_APPCAST_URL` to point any build at a test feed.

**Until releases carry a Developer ID signature and notarization, every
update is refused at the Gatekeeper check.** This is deliberate: an
unsigned download never replaces the app.

Appcast format: see `crates/bitdepth-update/src/appcast.rs`.

## Crash reports

- A panic writes `~/Library/Application Support/Bitdepth/Crashes/Bitdepth-<time>-<pid>.txt`.
  It holds the version, `git describe`, the macOS version, the panic and
  its location, the backtrace, the plugins loaded and the last 32
  commands run.
- Release builds keep their symbols (`CARGO_PROFILE_RELEASE_STRIP=none`
  in `build-release.sh`), so backtraces name functions.
- The running marker (`projects/recovery.rs`) shows whether the last run
  crashed. A panic that was caught and followed by a clean quit is not
  offered.
- A crash without a panic, such as a plugin's native code faulting,
  offers macOS's own report from `~/Library/Logs/DiagnosticReports`.
- At the next launch the app asks "Send crash report?". Nothing leaves
  the Mac without a yes. There is no report endpoint yet, so yes reveals
  the file in Finder for the user to attach.
- **Later:** when an endpoint exists, `Offer::show` in `crash.rs` uploads
  the file on yes instead of revealing it.

## Sign and notarize

`scripts/ship/mac-ship.sh` ships every macOS download, inside-out, so
each ticket travels with the file a buyer gets:

1. Build `Bloom.app` (`build-release.sh`) and every Bitdepth plugin as
   VST3, CLAP and AU (`bitdepth-plugins.sh`).
2. Make the run's own keychain from the Apple credentials
   (`keychain.sh`; it deletes it at exit).
3. Sign the plugins (Developer ID, hardened runtime, secure timestamp),
   notarize them as one zip and staple each one.
4. Copy the stapled VST3 and CLAP plugins into
   `Contents/Resources/Plugins`, then sign `bloom-mcp` and the app with
   `scripts/ship/Bloom.entitlements`: audio input, and library
   validation off so third-party plugins load. Notarize the app and
   staple it.
5. Build `Bloom-<version>.dmg` (`bloom-dmg.sh`), then sign, notarize and
   staple it.
6. Build `Bitdepth-Plugins-<version>.pkg` (`plugins-pkg.sh`): one choice
   per format into `/Library/Audio/Plug-Ins/{VST3,CLAP,Components}`,
   signed with Developer ID Installer and not relocatable, plus
   `Uninstall Bitdepth Plugins.command` and `Uninstall.txt` in
   `/Library/Application Support/Bitdepth Plugins`. Notarize and staple
   it. `--only Bitdepth<Name>` makes a single plugin's package.
7. Run `audit.sh` over the DMG, the pkg and every bundle in them.

`ci/ship.yaml` runs it on a macOS VM on the mini. The Apple credentials
are the owner's ctrl secrets, lent to that one step: a Developer ID
Application .p12, a Developer ID Installer .p12 and an App Store Connect
API key (`keychain.sh` names the variables). Until they are stored the
owner ships from their own Mac with `scripts/ship/sign-and-notarize.sh`
(its notarytool profile `bloom-notary`), and runs
`scripts/ship/audit.sh` on the result.

### The code-signing connection

ctrl lends the credentials as the `code-signing` role (ctrl.work
m-a02c0cdc): all seven variables or none, each value masked in the
step's output. They live on one connection, which bitdepth-audio's
project file declares and names for `code-signing`:

- dependency `apple-developer-id`: driver `apple-developer-id`, role
  `code-signing`, endpoint `https://appstoreconnect.apple.com`,
  provider `ctrl:provider/apple`.
- connection `bitdepth-audio-code-signing` under it: auth
  `{shape: none}`, `uses: [code-signing]`, `expiryWarningSecs: 2592000`,
  params `notary-api-key-id` and `notary-api-issuer` (the App Store
  Connect key's ids, public; lent as `NOTARY_API_KEY_ID` and
  `NOTARY_API_ISSUER`).
- project `connections`: `code-signing: ctrl:connection/bitdepth-audio-code-signing`.

Then the owner applies `ci/ship/credentials-page.json` (`ctrl apply -f`;
a work run may not open a page that takes secrets) and answers it. Each
of its five secrets names its slot (`MACOS_CERTIFICATE_P12_BASE64`,
`MACOS_CERTIFICATE_PASSWORD`, `MACOS_INSTALLER_P12_BASE64`,
`MACOS_INSTALLER_PASSWORD`, `NOTARY_API_KEY_P8_BASE64`), so the one
answer fills the connection.

Staple before running `appcast.sh`. Stapling changes the DMG's bytes,
and the appcast's SHA-256 must be of the final file.

## What the downloads are

`scripts/ship/audit.sh <file>...` says what a download really is. On a
Mac it runs `codesign -dv`, `spctl -a -vv` (execute for an app, install
for a .pkg or plugin bundle, open for a .dmg), `stapler validate` and
`pkgutil --check-signature`, on the file and on every bundle inside it.
It also runs `osslsigncode verify` on each program and plugin in a
Windows zip. A macOS item passes only when it is all of these:
Developer ID signed, with the hardened runtime and a secure timestamp,
accepted by spctl as "Notarized Developer ID", and stapled. The exit
status is 1 when any macOS item fails. `ci/ship.yaml` hands over only
files that pass.

`--json` writes the audit in the shape `scripts/site-facts.py` reads.
Commit a passing ship run's `audit.json` as `docs/ship/signing-audit.json`:
until that file exists and every macOS item in it is signed, notarized
and stapled, bitdepth.audio's /trust/ page says macOS signing is coming.

Pages (bitdepth.audio, llms.txt, the READMEs) claim no more than the
latest audit shows. As of 2026-12-22 no release has been audited:

| Download | What the scripts make | Verified |
| --- | --- | --- |
| Bloom DMG (`sign-and-notarize.sh`) | DMG Developer ID signed, notarized and stapled; the app inside is signed but carries no ticket of its own | no |
| Bloom "unstable" DMG (`bloom-signed-app.sh --dmg`) | Developer ID signed, **not notarized**: Gatekeeper refuses it on another Mac | no |
| Plugins inside Bloom.app | Developer ID signed, covered by the DMG's ticket | no |
| Standalone macOS plugin downloads | no script made them before `mac-ship.sh` | no |
| Windows zip | **unsigned**: SmartScreen warns on first run | yes, by construction (no certificate) |
| Linux tarball | unsigned, as Linux software usually is | yes |

## Appcast signing

The extension point is `crates/bitdepth-update/src/signature.rs`.
`verify` receives every fetched appcast before it is parsed, and today it
accepts all of them. To turn it on:

1. Set up an Ed25519 appcast-signing identity. The owner does this by
   hand; it never enters the repository.
2. In `appcast.sh`, at the marked line, sign `build/ship/appcast.json`
   and write `appcast.json.sig` (base64) beside it. Publish both.
3. In `signature.rs`, embed the public half and change `verify` to take
   the signature. In `updater.rs` (`newest`), fetch `<appcast url>.sig`
   and pass it in. Refuse the appcast if the signature is missing or
   wrong.
4. Add a test next to `tests/flow.rs` that serves an appcast with a wrong
   signature and expects `Status::Failed`.

Without appcast signing, someone who controls the appcast host can only
offer a DMG whose app still has to pass `codesign` and Gatekeeper. With
a Developer ID in place, that means it must be your signed build.

## Licensing (early access)

Not built yet. Where it plugs in:

- **Check.** Run it at launch in `tools/bitdepth-daw/src/main.rs`, after
  `crash::install()` and before the studio window opens. Keep it in its
  own `src/license.rs`. Cache the result in
  `~/Library/Application Support/Bitdepth/` so the app also starts
  offline.
- **UI.** Add a ☰ menu entry (`projects/menu.rs`, the `APP` group beside
  About) for entering or viewing the license. Show the license state in
  About.
- **Updates.** Decide whether an expired early-access license still
  gets updates. If it does not, filter in `update.rs` before
  `Updater::check_if_due`. The update crate itself stays license-free.
- **Signing.** Licensing and Developer ID signing are separate. Signing
  only proves who built the app.

## Dry runs

```sh
scripts/ship/build-release.sh --dry-run
scripts/ship/dmg.sh --dry-run
scripts/ship/appcast.sh --dry-run --url https://example.invalid/Bitdepth.dmg
```
