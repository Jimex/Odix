//! Numbers in views. A number keeps the characters it has in the entry and is compared by its exact
//! value, as a decimal: never as text, and never through a binary fraction.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use minijinja::value::{Object, ObjectRepr, Value, ValueKind};

/// Longer numbers can be put out but not compared, so that a comparison always takes a short time.
const MAX_COMPARED: usize = 1000;

/// A number that isn't a plain integer: a decimal, one with an exponent, `-0`, or one over 64 bits.
/// Plain integers stay the engine's own, because lists are indexed with them.
#[derive(Debug)]
struct Number(String);

impl Object for Number {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    /// Like a plain integer: only zero counts as false.
    fn is_true(self: &Arc<Self>) -> bool {
        self.0.bytes().take_while(|b| !matches!(b, b'e' | b'E')).any(|b| matches!(b, b'1'..=b'9'))
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The value of a number as JSON writes it.
pub fn value(n: &str) -> Value {
    match n.parse::<i64>() {
        Ok(v) if v.to_string() == n => Value::from(v),
        _ => Value::from_object(Number(n.to_owned())),
    }
}

/// A number as it is written; None for any other value.
pub fn written(v: &Value) -> Option<String> {
    match v.downcast_object_ref::<Number>() {
        Some(n) => Some(n.0.clone()),
        None => (v.kind() == ValueKind::Number).then(|| v.to_string()),
    }
}

/// The value 0.`digits` × 10^`point`. Zero has no digits.
struct Decimal {
    negative: bool,
    digits: Vec<u8>,
    point: i64,
}

fn decimal(n: &str) -> Result<Decimal, String> {
    if n.len() > MAX_COMPARED {
        return Err(format!("a number with more than {MAX_COMPARED} characters can't be compared"));
    }
    let (negative, rest) = n.strip_prefix('-').map_or((false, n), |r| (true, r));
    let (mantissa, exponent) = rest.split_once(['e', 'E']).unwrap_or((rest, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).collect();
    let zeros = digits.iter().take_while(|&&b| b == b'0').count();
    digits.drain(..zeros);
    digits.truncate(digits.iter().rposition(|&b| b != b'0').map_or(0, |p| p + 1));
    if digits.is_empty() {
        return Ok(Decimal { negative: false, digits, point: 0 });
    }
    let point = exponent.parse::<i64>().ok().and_then(|e| e.checked_add(whole.len() as i64 - zeros as i64));
    let point = point.ok_or_else(|| format!("the exponent of {n} is too large to compare"))?;
    Ok(Decimal { negative, digits, point })
}

/// Compares two numbers, as they are written, by their exact values.
pub fn compare(a: &str, b: &str) -> Result<Ordering, String> {
    let (a, b) = (decimal(a)?, decimal(b)?);
    let sign = |d: &Decimal| if d.digits.is_empty() { 0 } else if d.negative { -1 } else { 1 };
    // Neither ends in a zero, so of two that start alike the longer one is the larger.
    let size = |a: &Decimal, b: &Decimal| a.point.cmp(&b.point).then_with(|| a.digits.cmp(&b.digits));
    Ok(sign(&a).cmp(&sign(&b)).then_with(|| if a.negative { size(&b, &a) } else { size(&a, &b) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In order; those in one row are equal.
    const ROWS: [&[&str]; 22] = [
        &["-1e30"], &["-20", "-2e1", "-20.0"], &["-10.5", "-10.50", "-1.05E1"], &["-9.5"], &["-1.5", "-1.50", "-15e-1"], &["-0.001", "-1e-3"],
        &["0", "-0", "0.0", "-0.00", "0e5", "0E-99999999999999999999"], &["1e-400"], &["1e-3", "0.001", "0.0010"], &["0.1", "0.10", "1e-1"], &["0.10000000000000000001"],
        &["1", "1.0", "1e0", "10e-1", "0.1e1"], &["1.1", "1.10", "11E-1"], &["2", "2.00", "2e+0"], &["9.50"], &["10", "1e1", "10.0"], &["10.50"], &["20"], &["100", "1e2"], &["1000", "1e3", "1E+03", "1000.0"],
        &["9007199254740992", "9007199254740992.0"], &["9007199254740993"],
    ];

    #[test]
    fn by_the_exact_value() {
        for (i, a) in ROWS.iter().enumerate() {
            for (j, b) in ROWS.iter().enumerate() {
                for (x, y) in a.iter().flat_map(|x| b.iter().map(move |y| (x, y))) {
                    assert_eq!(compare(x, y), Ok(i.cmp(&j)), "{x} {y}");
                }
            }
        }
        assert_eq!(compare("1e400", "1e401"), Ok(Ordering::Less));
        assert_eq!(compare("12345678901234567890123", "5"), Ok(Ordering::Greater));
    }

    /// Against integers scaled to the same number of places, for many made-up numbers.
    #[test]
    fn like_integers() {
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..100_000 {
            let mut one = || {
                let most = 10u64.pow(1 + next(4) as u32);
                let (m, places, e) = (next(most) as i128, next(4) as u32, next(7) as i32 - 3);
                let m = if next(3) == 0 { -m } else { m };
                let digits = format!("{:0>w$}", m.abs(), w = places as usize + 1);
                let (whole, fraction) = digits.split_at(digits.len() - places as usize);
                let dot = if places > 0 { "." } else { "" };
                let e10 = if e == 0 && next(2) == 0 { String::new() } else { format!("e{e}") };
                (format!("{}{whole}{dot}{fraction}{e10}", if m < 0 { "-" } else { "" }), m * 10i128.pow((e + 8 - places as i32) as u32))
            };
            let ((x, a), (y, b)) = (one(), one());
            assert_eq!(compare(&x, &y), Ok(a.cmp(&b)), "{x} {y}");
        }
    }

    #[test]
    fn what_cant_be_compared_says_so() {
        assert!(compare("1e99999999999999999999", "1").unwrap_err().contains("exponent"));
        assert!(compare("1e9223372036854775807", "1").unwrap_err().contains("exponent"));
        assert!(compare(&"1".repeat(1001), "1").unwrap_err().contains("1000 characters"));
    }
}
