//! What Bloom says when a take stopped on its own: why, and what became
//! of the audio recorded until then.

use bitdepth_engine::TakeStop;

use super::space::size;

/// The standing message for a take that stopped because of `why`, with
/// `kept` seconds of it on the timeline.
pub fn message(why: &TakeStop, kept: f64) -> String {
    let cause = match why {
        TakeStop::Write { .. } if why.disk_full() => "the disk is full".to_string(),
        TakeStop::Write { error, .. } => format!("the take could not be written ({error})"),
        TakeStop::LowSpace { free } => {
            format!("the disk is almost full ({} left)", size(*free))
        }
        TakeStop::TooLong { .. } => "the take reached the 4 GB limit of a WAV file".to_string(),
    };
    let kept = if kept > 0.0 {
        format!(
            "The {} recorded until then are kept, on the timeline.",
            length(kept)
        )
    } else {
        "Nothing had been recorded yet.".to_string()
    };
    let next = match why {
        TakeStop::TooLong { .. } => "Record again to carry on in a new take.",
        TakeStop::Write { .. } if !why.disk_full() => "Check the disk before recording again.",
        _ => "Free up disk space before recording again.",
    };
    format!("recording stopped: {cause}. {kept} {next}")
}

/// `seconds` for a person: "0.4 s", "42 s", "6 min 2 s", "1 h 37 min".
pub fn length(seconds: f64) -> String {
    if seconds < 10.0 {
        return format!("{:.1} s", seconds.max(0.0));
    }
    let s = seconds as u64;
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn the_message_names_the_cause_and_what_was_kept() {
        let full = TakeStop::Write {
            path: "take.wav".into(),
            error: io::ErrorKind::StorageFull.into(),
        };
        assert_eq!(
            message(&full, 362.4),
            "recording stopped: the disk is full. The 6 min 2 s recorded until then are kept, on the timeline. Free up disk space before recording again."
        );
        assert_eq!(
            message(&TakeStop::LowSpace { free: 212 << 20 }, 0.0),
            "recording stopped: the disk is almost full (212 MB left). Nothing had been recorded yet. Free up disk space before recording again."
        );
        let unplugged = TakeStop::Write {
            path: "take.wav".into(),
            error: io::Error::other("the drive went away"),
        };
        assert_eq!(
            (length(0.125), length(42.9)),
            ("0.1 s".into(), "42 s".into())
        );
        let m = message(&unplugged, 5820.0);
        assert!(m.starts_with("recording stopped: the take could not be written (the drive went away). The 1 h 37 min recorded"), "{m}");
    }
}
