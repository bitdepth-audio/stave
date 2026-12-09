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
//! Pure but for [`blessing`], which reads the environment: text in, text
//! out; the test reads and writes the file.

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

/// How a column's records become budgets.
#[derive(Copy, Clone)]
pub struct Rule {
    /// A measurement as it is recorded (its precision in the sheet).
    pub round: fn(f64) -> f64,
    /// The budget of a recorded measurement.
    pub budget: fn(f64) -> f64,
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
/// measurement where the cell has none or its budget would tighten.
pub fn hold(cell: &mut Cell, measured: f64, rule: Rule, bless: bool) -> Result<f64, String> {
    let rounded = (rule.round)(measured);
    if bless && cell.is_none_or(|r| (rule.budget)(rounded) < r.budget(rule)) && rounded.is_finite()
    {
        *cell = Some(Record {
            measured: rounded,
            set: None,
        });
    }
    let Some(record) = *cell else {
        return Err("no record: STAVE_BLESS=1 writes it".into());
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

/// `x` to `places` decimal places.
pub fn decimals(x: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (x * scale).round() / scale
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
        round: |x| significant(x, 3),
        budget: |x| up_125(3.0 * x),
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
        let mut c = cell("0.0414").unwrap();
        assert_eq!(hold(&mut c, 0.06, RULE, false), Ok(0.2));
        assert!(hold(&mut c, 0.21, RULE, false).is_err());
        assert!(hold(&mut c, f64::NAN, RULE, false).is_err());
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
        assert_eq!(text(c), "0.0123");
        let mut set = cell("0.0414=0.1").unwrap();
        assert_eq!(hold(&mut set, 0.02, RULE, true), Ok(0.1));
        assert_eq!(text(set), "0.0414=0.1");
        assert_eq!(hold(&mut set, 0.01, RULE, true), Ok(0.05));
        assert_eq!(text(set), "0.01");
        // A worse one fails, blessing or not, and the record stays.
        assert!(hold(&mut c, 0.06, RULE, true).is_err());
        assert_eq!(text(c), "0.0123");
        // No record: a failure until blessed; never a NaN's.
        let mut unset = None;
        assert!(hold(&mut unset, 0.3, RULE, false).is_err());
        assert!(hold(&mut unset, f64::NAN, RULE, true).is_err());
        assert_eq!(hold(&mut unset, 0.3, RULE, true), Ok(1.0));
        assert_eq!(text(unset), "0.3");
    }
}
