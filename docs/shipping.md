# Shipping Bitdepth

How a Bitdepth release is built, packaged and published, and where
signing, notarization and licensing plug in once they are set up. Every
script under `scripts/ship/` takes `--dry-run`, which prints each step
without running it.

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
4. **Sign the app.** See [Sign and notarize](#sign-and-notarize). Until
   then the app is signed ad hoc.
5. **Package.** `scripts/ship/dmg.sh` writes `build/Bitdepth-<version>.dmg`.
6. **Sign and notarize the DMG.** See [Sign and notarize](#sign-and-notarize).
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

Not set up yet. The owner sets up the signing identity and notarization
access by hand on the release Mac; none of it goes in the repository or
the scripts. Each step below says where it goes.

1. **Sign the app.** In `build-release.sh`, replace the ad hoc
   `codesign --sign -` line with a Developer ID Application signature
   using the hardened runtime (`codesign --options runtime --timestamp`)
   and an entitlements file at `scripts/ship/Bitdepth.entitlements`. It
   needs:
   - `com.apple.security.device.audio-input`, for recording.
   - `com.apple.security.cs.disable-library-validation`, to load
     third-party VST3, CLAP and AU plugins signed by other teams.
   - `com.apple.security.cs.allow-jit` or `allow-unsigned-executable-memory`,
     only if a plugin needs it in testing.

   Sign nested code first, or keep `--deep` while the bundle holds only
   the one executable.
2. **Sign and notarize the DMG.** In `dmg.sh`, at the marked line after
   `hdiutil verify`:
   - Sign the DMG with the same identity, using `--timestamp`.
   - Notarize it with `xcrun notarytool submit <dmg> --wait`.
   - Staple it with `xcrun stapler staple <dmg>`.

   Staple before running `appcast.sh`. Stapling changes the DMG's bytes,
   and the appcast's SHA-256 must be of the final file.
3. **Check.** Run `spctl --assess --type open --context context:primary-signature -v <dmg>`.
   After installing, run `spctl --assess --type execute -v /Applications/Bloom.app`.
   These are the same Gatekeeper checks the updater runs.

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
