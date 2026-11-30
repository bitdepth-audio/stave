//! `ca-probe`: lists devices, opens the default output (and input), plays
//! a quiet sine, and reports callback timing, overloads, latency and
//! workgroup membership. Output-only sine by default, so no feedback.

#[cfg(target_os = "macos")]
mod args;
#[cfg(target_os = "macos")]
mod probe;
#[cfg(target_os = "macos")]
mod recorder;
#[cfg(target_os = "macos")]
mod stats;
#[cfg(target_os = "macos")]
mod workers;

#[cfg(target_os = "macos")]
fn main() {
    let args = match args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    if let Err(e) = probe::run(&args) {
        eprintln!("ca-probe: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("ca-probe: CoreAudio is only available on macOS");
    std::process::exit(1);
}
