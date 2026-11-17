use std::time::Duration;

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// Parses `--wait`: spans such as `90s`, `10m`, `1h30m` or `1h 30m`, with the units and
/// spellings of the humantime crate.
pub fn parse(text: &str) -> Result<Duration, String> {
    if text == "0" {
        return Ok(Duration::ZERO);
    }
    let mut rest = text.trim_start();
    if rest.is_empty() {
        return Err("expected a duration, such as 90s or 10m".into());
    }
    let mut total: u128 = 0;
    while !rest.is_empty() {
        let (whole, after) = split_digits(rest);
        if whole.is_empty() {
            return Err(format!("expected a number at {rest:?}"));
        }
        let (fraction, after) = match after.strip_prefix('.') {
            Some(after) => match split_digits(after) {
                (fraction, _) if fraction.is_empty() => {
                    return Err(format!("expected digits after {whole}."));
                }
                split => split,
            },
            None => (String::new(), after),
        };
        let after = after.trim_start();
        let end = after
            .find(|c: char| !(c.is_ascii_alphabetic() || c == 'µ'))
            .unwrap_or(after.len());
        let (unit, after) = after.split_at(end);
        let per_unit = unit_nanos(unit).ok_or_else(|| match unit {
            "" => format!("{whole} needs a unit, such as s, m or h"),
            _ => format!("unknown unit {unit:?}; use s, m, h, d or w"),
        })?;
        total = whole
            .parse::<u128>()
            .ok()
            .and_then(|n| n.checked_mul(per_unit))
            .and_then(|n| n.checked_add(total))
            .ok_or_else(too_large)?;
        if !fraction.is_empty() {
            let scale = u32::try_from(fraction.len())
                .ok()
                .and_then(|digits| 10u128.checked_pow(digits))
                .ok_or_else(too_large)?;
            let part = fraction
                .parse::<u128>()
                .ok()
                .and_then(|n| n.checked_mul(per_unit))
                .ok_or_else(too_large)?;
            if part % scale != 0 {
                return Err(format!(
                    "{whole}.{fraction}{unit} is finer than a nanosecond"
                ));
            }
            total = total.checked_add(part / scale).ok_or_else(too_large)?;
        }
        rest = after.trim_start();
    }
    let secs = u64::try_from(total / NANOS_PER_SEC).map_err(|_| too_large())?;
    Ok(Duration::new(secs, (total % NANOS_PER_SEC) as u32))
}

/// The digits at the start of `text`, skipping whitespace among them as humantime does.
fn split_digits(text: &str) -> (String, &str) {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c.is_whitespace()))
        .unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    (number.chars().filter(char::is_ascii_digit).collect(), rest)
}

fn too_large() -> String {
    "the duration is too large".into()
}

fn unit_nanos(unit: &str) -> Option<u128> {
    let secs = |n: u128| n * NANOS_PER_SEC;
    Some(match unit {
        "nanos" | "nsec" | "ns" => 1,
        "usec" | "us" | "µs" => 1_000,
        "millis" | "msec" | "ms" => 1_000_000,
        "seconds" | "second" | "secs" | "sec" | "s" => secs(1),
        "minutes" | "minute" | "min" | "mins" | "m" => secs(60),
        "hours" | "hour" | "hr" | "hrs" | "h" => secs(3_600),
        "days" | "day" | "d" => secs(86_400),
        "weeks" | "week" | "wk" | "wks" | "w" => secs(604_800),
        "months" | "month" | "M" => secs(2_630_016),
        "years" | "year" | "yr" | "yrs" | "y" => secs(31_557_600),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_humantimes_spans_and_units() {
        let secs = Duration::from_secs;
        for (text, expected) in [
            ("90s", secs(90)),
            ("10m", secs(600)),
            ("1h30m", secs(5_400)),
            ("1h 30m", secs(5_400)),
            (" 2 hours 5 min ", secs(7_500)),
            ("1.5h", secs(5_400)),
            ("2days", secs(172_800)),
            ("1w", secs(604_800)),
            ("1M", secs(2_630_016)),
            ("1y", secs(31_557_600)),
            ("250ms", Duration::from_millis(250)),
            ("3µs", Duration::from_micros(3)),
            ("7ns", Duration::from_nanos(7)),
            ("0s", Duration::ZERO),
            ("0", Duration::ZERO),
            ("1 0s", secs(10)),
            ("1 .5h", secs(5_400)),
            ("1. 5h", secs(5_400)),
        ] {
            assert_eq!(parse(text), Ok(expected), "{text:?}");
        }
    }

    #[test]
    fn refuses_what_humantime_refuses() {
        for (text, message) in [
            ("", "expected a duration"),
            ("   ", "expected a duration"),
            ("90", "90 needs a unit"),
            (" 0", "0 needs a unit"),
            ("10x", "unknown unit \"x\""),
            ("h", "expected a number at \"h\""),
            ("-1s", "expected a number at \"-1s\""),
            ("1.s", "expected digits after 1."),
            ("1.5ns", "finer than a nanosecond"),
            ("1s,2s", "expected a number at \",2s\""),
            ("99999999999999999999999999999999999999999y", "too large"),
            ("600000000000y", "too large"),
        ] {
            let err = parse(text).unwrap_err();
            assert!(err.contains(message), "{text:?}: {err}");
        }
    }
}
