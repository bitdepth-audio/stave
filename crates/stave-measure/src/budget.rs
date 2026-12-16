//! Blessed budgets: a test's budgets as a sheet of recorded measurements,
//! each budget one [`Rule`] of its record — the measurement with the
//! rule's margin — so the sheet holds what was measured and the code holds
//! the margin, once.
//!
//! A sheet is text, a row a line of tab-separated fields (`#` lines are
//! comments and stay where they are): the row's names, then its cells,
//! whatever the test that owns the sheet reads them as. A cell is
//!
//! ```text
//! 0.0788        the measurement the budget was set from
//! 0.0788=0.2    the budget set by hand at 0.2, whatever the rule gives
//! ?             no record yet: blessing writes it
//! ```
//!
//! [`hold`] compares a measurement with its cell. Blessing
//! ([`blessing`]: `STAVE_BLESS=1`) records a measurement only where that
//! tightens the budget or the cell has none: a measurement over its
//! budget fails, blessing or not. Loosening is an edit of the sheet — a
//! hand-set budget, or the cell back to `?` and a bless — which its diff
//! shows.
//!
//! A sheet and its test name the same things ([`agree`]): a row nothing
//! measures, a measurement with no row and a sheet no test opens each
//! fail.
//!
//! Pure but for [`blessing`], which reads the environment: text in, text
//! out; the test reads and writes the file.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;

/// Whether this run blesses — rewrites the committed files (sheets,
/// goldens, fingerprints, plans) its tests would otherwise hold:
/// `STAVE_BLESS=1`, and no other value (`0`, empty and unset hold).
///
/// # Panics
///
/// With `STAVE_BLESS=1` under `CI`: a bless there passes every `?` and
/// moved record and writes into a checkout nobody reads.
pub fn blessing() -> bool {
    blesses(
        std::env::var_os("STAVE_BLESS").as_deref(),
        std::env::var_os("CI").is_some(),
    )
    .unwrap_or_else(|refusal| panic!("{refusal}"))
}

/// [`blessing`] of `STAVE_BLESS`'s value, under CI or not.
fn blesses(stave_bless: Option<&OsStr>, ci: bool) -> Result<bool, &'static str> {
    match (stave_bless.is_some_and(|value| value == "1"), ci) {
        (true, true) => Err("STAVE_BLESS=1 under CI: bless at a desk, and commit what it wrote"),
        (bless, _) => Ok(bless),
    }
}

/// How a column's records become budgets. A measurement holds the
/// budget of its own record: [`hold`] records none that would not.
#[derive(Copy, Clone)]
pub struct Rule {
    /// A measurement as it is recorded: at its precision in the sheet,
    /// and never under the measurement ([`decimals_up`],
    /// [`significant_up`]) — rounded down, a record could sit on the
    /// better side of a line the measurement is over.
    pub round: fn(f64) -> f64,
    /// The budget of a recorded measurement.
    pub budget: fn(f64) -> f64,
}

/// How far under a threshold a record sits before the threshold alone
/// holds it, in the record's unit (dB: every threshold here is one).
pub const GUARD: f64 = 1.0;

/// The budget of `record` under a threshold: a limit that is no margin
/// over the record (an audibility line). A record more than [`GUARD`]
/// under it is held to `limit`. Any other is a finding, held to
/// `finding(record)`, its own margin over the record, so it cannot get
/// worse unnoticed: a record over the limit, and one within the guard
/// under it — recorded on one machine, that one would otherwise fail on
/// another's `libm` by a rounding error, which is no regression.
pub fn threshold(record: f64, limit: f64, finding: fn(f64) -> f64) -> f64 {
    if record <= limit - GUARD {
        limit
    } else {
        finding(record)
    }
}

/// A cell's record: the measurement, and the budget where it is set by
/// hand.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Record {
    pub measured: f64,
    pub set: Option<f64>,
}

impl Record {
    pub fn budget(self, rule: Rule) -> f64 {
        self.set.unwrap_or_else(|| (rule.budget)(self.measured))
    }
}

/// A cell: its record, or none yet (`?`).
pub type Cell = Option<Record>;

/// Read a cell.
pub fn cell(text: &str) -> Result<Cell, String> {
    let number = |s: &str| {
        s.parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or_else(|| format!("`{text}` is not a cell (a number, `number=budget` or `?`)"))
    };
    Ok(match text.split_once('=') {
        _ if text == "?" => None,
        None => Some(Record {
            measured: number(text)?,
            set: None,
        }),
        Some((measured, set)) => Some(Record {
            measured: number(measured)?,
            set: Some(number(set)?),
        }),
    })
}

/// Write a cell: what [`cell`] reads.
pub fn text(cell: Cell) -> String {
    let number = |x: f64| {
        if x != 0.0 && x.abs() < 1e-4 {
            format!("{x:e}")
        } else {
            format!("{x}")
        }
    };
    match cell {
        None => "?".into(),
        Some(Record {
            measured,
            set: None,
        }) => number(measured),
        Some(Record {
            measured,
            set: Some(set),
        }) => format!("{}={}", number(measured), number(set)),
    }
}

/// Hold `measured` to its cell: its budget, or why it fails (over the
/// budget, not a number, or no record). Blessing first records the
/// measurement where the cell has none or its budget would tighten —
/// and only a record whose budget the measurement holds.
pub fn hold(cell: &mut Cell, measured: f64, rule: Rule, bless: bool) -> Result<f64, String> {
    let rounded = (rule.round)(measured);
    let own = (rule.budget)(rounded);
    if bless && rounded.is_finite() && measured <= own && cell.is_none_or(|r| own < r.budget(rule))
    {
        *cell = Some(Record {
            measured: rounded,
            set: None,
        });
    }
    let Some(record) = *cell else {
        return Err(if bless {
            format!(
                "{} is no record: over the budget {} it would set",
                significant(measured, 4),
                significant(own, 4)
            )
        } else {
            "no record: STAVE_BLESS=1 writes it".into()
        });
    };
    let budget = record.budget(rule);
    if measured <= budget {
        Ok(budget)
    } else {
        Err(format!(
            "{} over its budget {} (recorded {})",
            significant(measured, 4),
            significant(budget, 4),
            record.measured
        ))
    }
}

/// The worst (largest) of `readings`, and not a number if any is:
/// `f64::max` alone drops a NaN, which would then pass as the others'
/// worst. `None` of no readings.
pub fn worst(readings: impl IntoIterator<Item = f64>) -> Option<f64> {
    readings.into_iter().reduce(|a, b| {
        if a.is_nan() || b.is_nan() {
            f64::NAN
        } else {
            a.max(b)
        }
    })
}

/// `x` to `figures` significant figures.
pub fn significant(x: f64, figures: usize) -> f64 {
    format!("{x:.*e}", figures - 1).parse().unwrap_or(x)
}

/// `x` to `figures` significant figures, never under it: the nearest,
/// or one of the last figure more.
pub fn significant_up(x: f64, figures: usize) -> f64 {
    let nearest = significant(x, figures);
    if nearest >= x || !x.is_finite() {
        return nearest;
    }
    let digits = format!("{nearest:e}");
    let exponent: i32 = digits
        .split_once('e')
        .and_then(|(_, e)| e.parse().ok())
        .unwrap_or(0);
    significant(nearest + 10f64.powi(exponent + 1 - figures as i32), figures)
}

/// `x` to `places` decimal places.
pub fn decimals(x: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (x * scale).round() / scale
}

/// `x` to `places` decimal places, never under it: the nearest, or one
/// of the last place more.
pub fn decimals_up(x: f64, places: i32) -> f64 {
    let nearest = decimals(x, places);
    if nearest >= x {
        nearest
    } else {
        decimals(nearest + 10f64.powi(-places), places)
    }
}

/// `x` rounded up to the next 1, 2 or 5 of its decade, as the decimal
/// one would type (`5e-4`); 0 for anything not above it. Through `x`'s
/// decimal digits, not `log10`: the same bits on every platform.
pub fn up_125(x: f64) -> f64 {
    if x.is_nan() || x <= 0.0 {
        return 0.0;
    }
    let digits = format!("{x:e}");
    let (mantissa, exponent) = digits.split_once('e').unwrap_or((&digits, "0"));
    let (mantissa, exponent): (f64, i32) = (
        mantissa.parse().unwrap_or(10.0),
        exponent.parse().unwrap_or(0),
    );
    let step = match mantissa {
        m if m <= 1.0 => format!("1e{exponent}"),
        m if m <= 2.0 => format!("2e{exponent}"),
        m if m <= 5.0 => format!("5e{exponent}"),
        _ => format!("1e{}", exponent + 1),
    };
    step.parse().unwrap_or(x)
}

/// A sheet and its test tied both ways: `Ok` when the `sheet` names
/// what the test `measured`, each row once (a measurement may be named
/// more than once: one for each rate of a class). Otherwise what the
/// sheet has twice, what it has that nothing measures — a row that would
/// hold nothing — and what is measured with no row — a measurement
/// nothing would hold. The same of a directory's sheets and the tests
/// that open them.
pub fn agree<K: Ord + fmt::Debug>(
    sheet: impl IntoIterator<Item = K>,
    measured: impl IntoIterator<Item = K>,
) -> Result<(), String> {
    let mut rows = BTreeSet::new();
    let mut twice = Vec::new();
    for row in sheet {
        if let Some(row) = rows.replace(row) {
            twice.push(row);
        }
    }
    let measured: BTreeSet<K> = measured.into_iter().collect();
    let faults: Vec<String> = [
        ("in the sheet twice", twice.iter().collect::<Vec<_>>()),
        (
            "in the sheet, not measured",
            rows.difference(&measured).collect(),
        ),
        (
            "measured, not in the sheet",
            measured.difference(&rows).collect(),
        ),
    ]
    .into_iter()
    .filter(|(_, keys)| !keys.is_empty())
    .map(|(fault, keys)| format!("{fault}: {keys:?}"))
    .collect();
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults.join("; "))
    }
}

/// A sheet: its lines in order, each a comment (or blank) kept as
/// written, or a row's fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet(Vec<Line>);

#[derive(Clone, Debug, PartialEq)]
enum Line {
    Comment(String),
    Row(Vec<String>),
}

impl Sheet {
    pub fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .map(|line| {
                    if line.is_empty() || line.starts_with('#') {
                        Line::Comment(line.into())
                    } else {
                        Line::Row(line.split('\t').map(str::to_owned).collect())
                    }
                })
                .collect(),
        )
    }

    pub fn rows(&self) -> impl Iterator<Item = &[String]> {
        self.0.iter().filter_map(|line| match line {
            Line::Row(fields) => Some(fields.as_slice()),
            Line::Comment(_) => None,
        })
    }

    pub fn rows_mut(&mut self) -> impl Iterator<Item = &mut Vec<String>> {
        self.0.iter_mut().filter_map(|line| match line {
            Line::Row(fields) => Some(fields),
            Line::Comment(_) => None,
        })
    }

    pub fn push(&mut self, fields: Vec<String>) {
        self.0.push(Line::Row(fields));
    }
}

impl fmt::Display for Sheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in &self.0 {
            match line {
                Line::Comment(text) => writeln!(f, "{text}")?,
                Line::Row(fields) => writeln!(f, "{}", fields.join("\t"))?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three times the measurement, to three figures.
    const RULE: Rule = Rule {
        round: |x| significant_up(x, 3),
        budget: |x| up_125(3.0 * x),
    };

    /// A threshold at −10; a finding is held 3 above itself.
    const LINE: Rule = Rule {
        round: |x| decimals_up(x, 1),
        budget: |x| threshold(x, -10.0, |x| decimals(x + 3.0, 1)),
    };

    #[test]
    fn only_stave_bless_1_blesses_and_never_under_ci() {
        let value = |v: &'static str| Some(OsStr::new(v));
        assert_eq!(blesses(value("1"), false), Ok(true));
        for held in [None, value("0"), value(""), value("true"), value("11")] {
            assert_eq!(blesses(held, false), Ok(false), "{held:?}");
            assert_eq!(blesses(held, true), Ok(false), "{held:?}");
        }
        assert!(blesses(value("1"), true).is_err());
    }

    #[test]
    fn a_sheet_reads_back_as_written() {
        let written = "# what it holds\nBla\tShipping\t0.0414\t0.126=0.2\t?\ta note\n\n";
        let sheet = Sheet::parse(written);
        assert_eq!(sheet.to_string(), written);
        // A Windows checkout's line endings read the same.
        assert_eq!(Sheet::parse(&written.replace('\n', "\r\n")), sheet);
        let row = sheet.rows().next().unwrap();
        let cells: Vec<Cell> = row[2..5].iter().map(|c| cell(c).unwrap()).collect();
        assert_eq!(cells[0].unwrap().budget(RULE), 0.2);
        assert_eq!(cells[1].unwrap().budget(RULE), 0.2);
        assert_eq!(cells[2], None);
        for (c, written) in cells.iter().zip(&row[2..5]) {
            assert_eq!(&text(*c), written);
        }
        assert_eq!(text(cell("1.06e-25").unwrap()), "1.06e-25");
        assert!(cell("0.1=").is_err() && cell("NaN").is_err() && cell("").is_err());
    }

    #[test]
    fn a_budget_is_its_rule_of_the_record() {
        for (x, up) in [
            (0.519, 1.0),
            (1.0, 1.0),
            (1.536, 2.0),
            (2.1e-7, 5e-7),
            (3.0 * 0.00017, 1e-3),
            (3.0 * 3.27e-11, 1e-10),
            (7.5e3, 1e4),
            (0.0, 0.0),
            (f64::NAN, 0.0),
        ] {
            assert_eq!(up_125(x), up);
        }
        assert_eq!(significant(0.012_349, 3), 0.0123);
        assert_eq!(decimals(-43.26, 1), -43.3);
        // Up: the same where the nearest is not under, one of the last
        // place more where it is; a typed decimal stays itself.
        for (x, places, up) in [
            (-43.26, 1, -43.2),
            (-9.96, 1, -9.9),
            (-10.04, 1, -10.0),
            (0.3, 1, 0.3),
            (0.300_000_1, 1, 0.4),
            (0.017, 3, 0.017),
            (0.0, 2, 0.0),
        ] {
            assert_eq!(decimals_up(x, places), up, "{x}");
        }
        for (x, figures, up) in [
            (0.012_349, 3, 0.0124),
            (0.0123, 3, 0.0123),
            (0.012_351, 3, 0.0124),
            (9.991e-5, 3, 1e-4),
            (3.65e-10, 3, 3.65e-10),
            (-0.012_349, 3, -0.0123),
            (0.0, 3, 0.0),
        ] {
            assert_eq!(significant_up(x, figures), up, "{x}");
        }
        assert!(decimals_up(f64::NAN, 1).is_nan() && significant_up(f64::NAN, 3).is_nan());
        let mut c = cell("0.0414").unwrap();
        assert_eq!(hold(&mut c, 0.06, RULE, false), Ok(0.2));
        assert!(hold(&mut c, 0.21, RULE, false).is_err());
        assert!(hold(&mut c, f64::NAN, RULE, false).is_err());
    }

    #[test]
    fn a_sheet_and_its_test_agree_both_ways() {
        assert_eq!(agree(["a", "b"], ["b", "a", "a"]), Ok(()));
        assert_eq!(agree::<&str>([], []), Ok(()));
        let fault = |sheet: &[&str], measured: &[&str]| agree(sheet, measured).unwrap_err();
        assert_eq!(
            fault(&["a", "b"], &["a"]),
            r#"in the sheet, not measured: ["b"]"#
        );
        assert_eq!(
            fault(&["a"], &["a", "b"]),
            r#"measured, not in the sheet: ["b"]"#
        );
        assert_eq!(
            fault(&["a", "b", "a"], &["a", "c"]),
            r#"in the sheet twice: ["a"]; in the sheet, not measured: ["b"]; measured, not in the sheet: ["c"]"#
        );
        // A sheet of comments alone holds nothing.
        assert!(agree(Sheet::parse("# nothing\n").rows(), [&["a".to_owned()][..]]).is_err());
    }

    #[test]
    fn the_worst_reading_is_not_a_number_if_any_is() {
        assert_eq!(worst([0.1, 0.3, -2.0]), Some(0.3));
        assert_eq!(worst([f64::NEG_INFINITY]), Some(f64::NEG_INFINITY));
        assert_eq!(worst([]), None);
        for readings in [
            [f64::NAN, 0.3, 0.1],
            [0.1, f64::NAN, 0.3],
            [0.1, 0.3, f64::NAN],
        ] {
            assert!(worst(readings).unwrap().is_nan(), "{readings:?}");
            // And held, it fails.
            let mut c = cell("0.0414").unwrap();
            assert!(hold(&mut c, worst(readings).unwrap(), RULE, false).is_err());
        }
    }

    #[test]
    fn a_bless_tightens_and_never_loosens() {
        // Within the same budget, the record stays (no churn).
        let mut c = cell("0.0414").unwrap();
        assert_eq!(hold(&mut c, 0.05, RULE, true), Ok(0.2));
        assert_eq!(text(c), "0.0414");
        // A better measurement tightens, and takes a hand-set budget's place.
        assert_eq!(hold(&mut c, 0.01234, RULE, true), Ok(0.05));
        assert_eq!(text(c), "0.0124");
        let mut set = cell("0.0414=0.1").unwrap();
        assert_eq!(hold(&mut set, 0.02, RULE, true), Ok(0.1));
        assert_eq!(text(set), "0.0414=0.1");
        assert_eq!(hold(&mut set, 0.01, RULE, true), Ok(0.05));
        assert_eq!(text(set), "0.01");
        // A worse one fails, blessing or not, and the record stays.
        assert!(hold(&mut c, 0.06, RULE, true).is_err());
        assert_eq!(text(c), "0.0124");
        // No record: a failure until blessed; never a NaN's.
        let mut unset = None;
        assert!(hold(&mut unset, 0.3, RULE, false).is_err());
        assert!(hold(&mut unset, f64::NAN, RULE, true).is_err());
        assert_eq!(hold(&mut unset, 0.3, RULE, true), Ok(1.0));
        assert_eq!(text(unset), "0.3");
    }

    #[test]
    fn a_threshold_holds_a_record_well_under_it_and_guards_one_near() {
        let budget = |record: &str| cell(record).unwrap().unwrap().budget(LINE);
        // Well under: the threshold itself.
        for record in ["-60", "-11.1", "-11"] {
            assert_eq!(budget(record), -10.0, "{record}");
        }
        // Within the guard under it, on it or over: its own margin.
        for (record, held) in [
            ("-10.9", -7.9),
            ("-10.3", -7.3),
            ("-10", -7.0),
            ("-9.9", -6.9),
            ("11.3", 14.3),
        ] {
            assert_eq!(budget(record), held, "{record}");
        }
        // So a record near the threshold holds another machine's reading
        // of it, and still not a regression past its margin.
        let mut near = cell("-10.3").unwrap();
        assert_eq!(hold(&mut near, -9.98, LINE, false), Ok(-7.3));
        assert!(hold(&mut near, -7.2, LINE, false).is_err());
        // A record well under does not hold a reading over the threshold.
        let mut under = cell("-11").unwrap();
        assert_eq!(hold(&mut under, -10.01, LINE, false), Ok(-10.0));
        assert!(hold(&mut under, -9.99, LINE, false).is_err());
    }

    #[test]
    fn a_record_holds_its_own_measurement_at_a_line() {
        // Just over the guard's edge: recorded on its side of it, a
        // finding it holds — to the nearest tenth it would read −11,
        // held to the −10 its neighbours are, a rounding error away.
        let mut near = None;
        assert_eq!(hold(&mut near, -10.96, LINE, true), Ok(-7.9));
        assert_eq!(text(near), "-10.9");
        // On the edge, and just under: the threshold.
        for (measured, record) in [(-11.0, "-11"), (-11.04, "-11"), (-11.06, "-11")] {
            let mut under = None;
            assert_eq!(hold(&mut under, measured, LINE, true), Ok(-10.0));
            assert_eq!(text(under), record);
        }
        // A record held to the threshold does not hold a measurement
        // over it, blessing or not, and stays.
        let mut c = cell("-11").unwrap();
        assert!(hold(&mut c, -9.96, LINE, true).is_err());
        assert!(hold(&mut c, -9.96, LINE, false).is_err());
        assert_eq!(text(c), "-11");
        // Whatever the rule, a bless records nothing its measurement fails.
        let flat = Rule {
            round: |x| significant_up(x, 3),
            budget: |_| 2e-4,
        };
        let mut unset = None;
        assert!(hold(&mut unset, 3e-4, flat, true).is_err());
        assert_eq!(unset, None);
        assert_eq!(hold(&mut unset, 1.234e-4, flat, true), Ok(2e-4));
        assert_eq!(text(unset), "0.000124");
        let cliff = Rule {
            round: |x| decimals(x, 1),
            budget: |x| if x <= -10.0 { -10.0 } else { x + 3.0 },
        };
        let mut crossed = None;
        assert!(hold(&mut crossed, -9.96, cliff, true).is_err());
        assert_eq!(crossed, None);
    }
}
