//! Command-line flags.

pub struct Args {
    pub frames: u32,
    pub rate: f64,
    pub seconds: f64,
    pub thru: bool,
    pub workers: usize,
    pub output_only: bool,
}

pub const USAGE: &str = "usage: ca-probe [--frames N=64] [--rate HZ=48000] [--seconds S=3] \
[--workers N=0] [--thru] [--output-only]\n\
Plays a -30 dBFS sine on the default output (input is opened but only \
monitored with --thru).";

pub fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        frames: 64,
        rate: 48000.0,
        seconds: 3.0,
        thru: false,
        workers: 0,
        output_only: false,
    };
    while let Some(flag) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match flag.as_str() {
            "--frames" => a.frames = num(&value("--frames")?)?,
            "--rate" => a.rate = num(&value("--rate")?)?,
            "--seconds" => a.seconds = num(&value("--seconds")?)?,
            "--workers" => a.workers = num(&value("--workers")?)?,
            "--thru" => a.thru = true,
            "--output-only" => a.output_only = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown flag {other}\n{USAGE}")),
        }
    }
    if a.thru && a.output_only {
        return Err("--thru needs input; drop --output-only".into());
    }
    Ok(a)
}

fn num<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("not a number: {s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn defaults_and_flags() {
        let a = p("").unwrap();
        assert_eq!(
            (a.frames, a.rate, a.seconds, a.thru, a.workers),
            (64, 48000.0, 3.0, false, 0)
        );
        let a = p("--frames 128 --workers 3 --thru --seconds 1.5").unwrap();
        assert_eq!(
            (a.frames, a.workers, a.thru, a.seconds),
            (128, 3, true, 1.5)
        );
        assert!(p("--frames").is_err());
        assert!(p("--bogus").is_err());
        assert!(p("--thru --output-only").is_err());
    }
}
