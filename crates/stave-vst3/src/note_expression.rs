//! VST3 note expression ↔ stave's: the type ids a plugin declares
//! (`INoteExpressionController`), each type's normalized mapping, and
//! the physical UI mapping hosts use to play MPE controllers into VST3
//! (`INoteExpressionPhysicalUIMapping`). Pure functions; the COM glue in
//! `wrapper::controller` and the processor's event reading call them.
//!
//! The type ids and value mappings are stave-core's
//! ([`vst3`](stave_core::note_expression::vst3)), shared with
//! stave-host's sending side.

use stave_core::NoteExpressionKind;

use crate::sys::*;

pub use stave_core::note_expression::vst3::{
    kind_of, normalized, plain, type_id, PRESSURE as PRESSURE_TYPE_ID,
};

/// What `INoteExpressionController::getNoteExpressionInfo` says of
/// `kind`: (title, short title, units, default, flags).
pub fn info(kind: NoteExpressionKind) -> (&'static str, &'static str, &'static str, f64, i32) {
    let (title, short, units) = match kind {
        NoteExpressionKind::Pitch => ("Tuning", "Tun", "st"),
        NoteExpressionKind::Timbre => ("Brightness", "Brt", "%"),
        NoteExpressionKind::Pressure => ("Pressure", "Prs", "%"),
        NoteExpressionKind::Volume => ("Volume", "Vol", "dB"),
        NoteExpressionKind::Pan => ("Pan", "Pan", ""),
        NoteExpressionKind::Vibrato => ("Vibrato", "Vib", "%"),
        NoteExpressionKind::Expression => ("Expression", "Exp", "%"),
    };
    let bipolar = matches!(kind, NoteExpressionKind::Pitch | NoteExpressionKind::Pan);
    let flags = if bipolar {
        NOTE_EXPRESSION_IS_BIPOLAR
    } else {
        0
    };
    (title, short, units, normalized(kind, kind.rest()), flags)
}

/// The type a host's physical control plays: X (sideways) is tuning,
/// Y brightness, pressure pressure, each when the plugin declares it.
pub fn physical(pui: u32, declared: &[NoteExpressionKind]) -> u32 {
    let kind = match pui {
        PUI_X_MOVEMENT => NoteExpressionKind::Pitch,
        PUI_Y_MOVEMENT => NoteExpressionKind::Timbre,
        PUI_PRESSURE => NoteExpressionKind::Pressure,
        _ => return NOTE_EXPRESSION_INVALID,
    };
    if declared.contains(&kind) {
        type_id(kind)
    } else {
        NOTE_EXPRESSION_INVALID
    }
}

/// A normalized `value` of `kind` as text, the way a host shows it.
pub fn text(kind: NoteExpressionKind, value: f64) -> String {
    let v = plain(kind, value);
    match kind {
        NoteExpressionKind::Pitch => format!("{v:+.2}"),
        NoteExpressionKind::Volume if v <= 0.0 => "-inf".to_string(),
        NoteExpressionKind::Volume => format!("{:+.1}", 20.0 * v.log10()),
        NoteExpressionKind::Pan => match v {
            v if (v - 0.5).abs() < 0.005 => "C".to_string(),
            v if v < 0.5 => format!("L{:.0}", (0.5 - v) * 200.0),
            v => format!("R{:.0}", (v - 0.5) * 200.0),
        },
        _ => format!("{:.0}", v * 100.0),
    }
}

/// [`text`] read back: the normalized value, if `s` is one.
pub fn parse(kind: NoteExpressionKind, s: &str) -> Option<f64> {
    let s = s.trim();
    let plain_value = match kind {
        NoteExpressionKind::Volume if s.eq_ignore_ascii_case("-inf") => 0.0,
        NoteExpressionKind::Volume => 10f32.powf(s.parse::<f32>().ok()? / 20.0),
        NoteExpressionKind::Pan if s.eq_ignore_ascii_case("c") => 0.5,
        NoteExpressionKind::Pan => {
            let (side, amount) = s.split_at(1);
            let amount = amount.parse::<f32>().ok()? / 200.0;
            match side {
                "L" | "l" => 0.5 - amount,
                "R" | "r" => 0.5 + amount,
                _ => return None,
            }
        }
        NoteExpressionKind::Pitch => s.parse::<f32>().ok()?,
        _ => s.parse::<f32>().ok()? / 100.0,
    };
    Some(normalized(kind, plain_value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_rests_where_the_sdk_says() {
        assert_eq!(
            info(NoteExpressionKind::Pitch).3,
            0.5,
            "tuning rests at its centre"
        );
        assert_eq!(
            info(NoteExpressionKind::Volume).3,
            0.25,
            "volume rests at unity"
        );
        assert_eq!(
            kind_of(NOTE_EXPRESSION_BRIGHTNESS),
            Some(NoteExpressionKind::Timbre)
        );
        assert_eq!(PRESSURE_TYPE_ID, NOTE_EXPRESSION_CUSTOM_START);
    }

    #[test]
    fn a_physical_control_plays_the_declared_kind() {
        let declared = [NoteExpressionKind::Pitch, NoteExpressionKind::Pressure];
        assert_eq!(physical(PUI_X_MOVEMENT, &declared), NOTE_EXPRESSION_TUNING);
        assert_eq!(
            physical(PUI_Y_MOVEMENT, &declared),
            NOTE_EXPRESSION_INVALID,
            "timbre is not declared"
        );
        assert_eq!(physical(PUI_PRESSURE, &declared), PRESSURE_TYPE_ID);
        assert_eq!(physical(7, &declared), NOTE_EXPRESSION_INVALID);
    }

    #[test]
    fn values_read_back_from_their_text() {
        for kind in NoteExpressionKind::ALL {
            for n in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let back = parse(kind, &text(kind, n))
                    .unwrap_or_else(|| panic!("{kind:?} {}", text(kind, n)));
                assert!(
                    (back - n).abs() < 0.01,
                    "{kind:?}: {n} → {} → {back}",
                    text(kind, n)
                );
            }
        }
        assert_eq!(text(NoteExpressionKind::Pitch, 0.55), "+12.00");
        assert_eq!(text(NoteExpressionKind::Volume, 0.25), "+0.0");
        assert_eq!(parse(NoteExpressionKind::Pan, "sideways"), None);
    }
}
