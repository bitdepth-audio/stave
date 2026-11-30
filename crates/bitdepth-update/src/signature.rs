//! EXTENSION POINT: appcast signature verification.
//!
//! Every appcast the updater fetches passes through [`verify`] before it
//! is parsed. Today it accepts every appcast: the chain of trust is HTTPS
//! for the appcast, the appcast's SHA-256 for the DMG, and `codesign` plus
//! Gatekeeper (`spctl`) for the app inside it.
//!
//! To sign appcasts (docs/shipping.md, "Appcast signing"):
//! 1. Make an Ed25519 key pair; keep the private key with the release
//!    signing credentials, never in the repository.
//! 2. Publish `appcast.json.sig` (the detached signature, base64) beside
//!    the appcast; `scripts/ship/appcast.sh` is where to produce it.
//! 3. Here: embed the public key, fetch `<appcast url>.sig` in
//!    `updater::check` and pass it in, and refuse an appcast whose
//!    signature is missing or does not verify.
//!
//! Until then a compromised appcast host can only offer a DMG whose app
//! still has to pass `codesign --verify` and Gatekeeper.

/// Whether `appcast` (the raw bytes as fetched) may be trusted.
pub fn verify(appcast: &[u8]) -> Result<(), String> {
    let _ = appcast;
    Ok(())
}
