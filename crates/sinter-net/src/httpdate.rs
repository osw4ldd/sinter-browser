//! HTTP date parsing (RFC 9110 §5.6.7): IMF-fixdate, RFC 850 and asctime, plus
//! the dash-separated `Expires` forms seen in cookies.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn month(s: &str) -> Option<u32> {
    let m = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let s = s.get(..3)?.to_ascii_lowercase();
    m.iter().position(|x| *x == s).map(|i| i as u32 + 1)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses an HTTP or cookie date. Returns `None` for anything unrecognized.
pub fn parse(s: &str) -> Option<SystemTime> {
    // Tokenize on separators used by all formats; drop the weekday.
    let tokens: Vec<&str> = s.split([' ', ',', '-']).filter(|t| !t.is_empty()).collect();
    let (mut day, mut mon, mut year, mut time) = (None, None, None, None);
    for t in tokens {
        if t.contains(':') {
            let parts: Vec<u32> = t
                .split(':')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            if let [h, m, s] = parts[..] {
                time = Some((h, m, s));
            }
        } else if let Some(m) = month(t).filter(|_| t.chars().all(char::is_alphabetic)) {
            // Weekday names never collide with month abbreviations.
            mon = Some(m);
        } else if let Ok(n) = t.parse::<u32>() {
            if day.is_none() && t.len() <= 2 {
                day = Some(n);
            } else {
                year = Some(n);
            }
        }
    }
    let mut year = i64::from(year?);
    if year < 70 {
        year += 2000;
    } else if year < 100 {
        year += 1900;
    }
    let (d, m, (h, mi, sec)) = (day?, mon?, time?);
    if !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let secs = days_from_civil(year, m, d) * 86_400 + i64::from(h * 3600 + mi * 60 + sec);
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: &str) -> u64 {
        parse(s)
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn formats() {
        assert_eq!(secs("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_777);
        assert_eq!(secs("Sunday, 06-Nov-94 08:49:37 GMT"), 784_111_777);
        assert_eq!(secs("Sun Nov  6 08:49:37 1994"), 784_111_777);
        assert_eq!(secs("Wed, 21-Oct-2015 07:28:00 GMT"), 1_445_412_480);
        assert!(parse("tomorrow").is_none());
    }
}
