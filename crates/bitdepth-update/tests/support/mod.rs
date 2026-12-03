//! Test fixtures: a localhost HTTP server, dummy app bundles (ad-hoc
//! signed) and DMGs of them, all in a temp folder.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

/// Serves `GET /<name>` from a map of files, until the test ends.
pub struct Server {
    pub base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl Server {
    pub fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                // Drain the headers.
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                    header.clear();
                }
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_string();
                let body = served.lock().unwrap().get(&path).cloned();
                let _ = match body {
                    Some(b) => stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes()).and_then(|_| stream.write_all(&b)),
                    None => stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
            }
        });
        Server { base, files }
    }

    pub fn put(&self, name: &str, body: Vec<u8>) {
        self.files.lock().unwrap().insert(name.to_string(), body);
    }

    pub fn url(&self, name: &str) -> String {
        format!("{}/{name}", self.base)
    }
}

/// A fresh, empty folder.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bitdepth-update-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sh(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `dir/Bloom.app` with this bundle id and version, ad-hoc signed.
pub fn app(dir: &Path, id: &str, version: &str) -> PathBuf {
    let app = dir.join("Bloom.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>Bitdepth</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
</dict></plist>"#
    );
    std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
    let exe = app.join("Contents/MacOS/Bloom");
    std::fs::write(&exe, format!("#!/bin/sh\necho {version}\n")).unwrap();
    sh(Command::new("chmod").arg("+x").arg(&exe));
    sh(Command::new("codesign")
        .args(["--sign", "-", "--force", "--timestamp=none"])
        .arg(&app));
    app
}

/// A compressed DMG holding `app`.
pub fn dmg(app: &Path, out: &Path) -> Vec<u8> {
    sh(Command::new("hdiutil")
        .args([
            "create",
            "-quiet",
            "-ov",
            "-format",
            "UDZO",
            "-volname",
            "Bloom",
            "-srcfolder",
        ])
        .arg(app.parent().unwrap())
        .arg(out));
    std::fs::read(out).unwrap()
}

/// SHA-256 of `bytes`, lowercase hex.
pub fn sha256(bytes: &[u8], scratch: &Path) -> String {
    let p = scratch.join("digest-input");
    std::fs::write(&p, bytes).unwrap();
    bitdepth_update::digest::sha256(&p).unwrap()
}
