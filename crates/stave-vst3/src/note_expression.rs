//! VST3 note expression ↔ stave's: the type ids a plugin declares
//! (`INoteExpressionController`), each type's normalized mapping, and
//! the physical UI mapping hosts use to play MPE controllers into VST3
//! (`INoteExpressionPhysicalUIMapping`). Pure functions; the COM glue in
//! `wrapper::controller` and the processor's event reading call them.
//!
//! VST3 has no pressure type of its own (it has poly pressure events,
//! which arrive as [`Pressure`](NoteExpressionKind::Pressure) too), so
//! pressure is declared as the first custom type.

use stave_core::NoteExpressionKind;

use crate::sys::*;

/// The custom type id a declared pressure is served as.
pub const PRESSURE_TYPE_ID: u32 = NOTE_EXPRESSION_CUSTOM_START;

/// VST3's type id for `kind`.
pub const fn type_id(kind: NoteExpressionKind) -> u32 {
    match kind {
        NoteExpressionKind::Volume => NOTE_EXPRESSION_VOLUME,
        NoteExpressionKind::Pan => NOTE_EXPRESSION_PAN,
        NoteExpressionKind::Pitch => NOTE_EXPRESSION_TUNING,
        NoteExpressionKind::Vibrato => NOTE_EXPRESSION_VIBRATO,
        NoteExpressionKind::Expression => NOTE_EXPRESSION_EXPRESSION,
        NoteExpressionKind::Timbre => NOTE_EXPRESSION_BRIGHTNESS,
        NoteExpressionKind::Pressure => PRESSURE_TYPE_ID,
    }
}

/// The stave kind VST3 type `id` is, if any.
pub fn kind_of(id: u32) -> Option<NoteExpressionKind> {
    NoteExpressionKind::ALL
        .into_iter()
        .find(|&k| type_id(k) == id)
}

/// `value` (in the kind's units) as VST3's normalized value: volume's
/// 0.25 is unity (×4), tuning is ±120 semitones about 0.5, the rest
/// 0..=1 as they are.
pub fn normalized(kind: NoteExpressionKind, value: f32) -> f64 {
    let v = f64::from(kind.clamp(value));
    match kind {
        NoteExpressionKind::Volume => v / 4.0,
        NoteExpressionKind::Pitch => (v / 240.0 + 0.5).clamp(0.0, 1.0),
        _ => v,
    }
}

/// VST3's normalized `value` in `kind`'s units (the inverse of
/// [`normalized`]).
pub fn plain(kind: NoteExpressionKind, value: f64) -> f32 {
    let n = value.clamp(0.0, 1.0);
    (match kind {
        NoteExpressionKind::Volume => 4.0 * n,
        NoteExpressionKind::Pitch => 240.0 * (n - 0.5),
        _ => n,
    }) as f32
}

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
    fn every_kind_maps_both_ways_as_the_sdk_defines_it() {
        for kind in NoteExpressionKind::ALL {
            assert_eq!(kind_of(type_id(kind)), Some(kind));
            for value in [0.0f32, 0.25, 0.5, 1.0] {
                let v = kind.clamp(value);
                assert!(
                    (plain(kind, normalized(kind, v)) - v).abs() < 1e-6,
                    "{kind:?} {v}"
                );
            }
        }
        // ivstnoteexpression.h: volume 0.25 = 0 dB; tuning
        // plain = 240 · (norm − 0.5).
        assert_eq!(normalized(NoteExpressionKind::Volume, 1.0), 0.25);
        assert_eq!(plain(NoteExpressionKind::Pitch, 0.5 + 12.0 / 240.0), 12.0);
        assert_eq!(normalized(NoteExpressionKind::Pitch, -120.0), 0.0);
        assert_eq!(
            kind_of(NOTE_EXPRESSION_BRIGHTNESS),
            Some(NoteExpressionKind::Timbre)
        );
        assert_eq!(kind_of(6), None, "text is not a stave kind");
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
