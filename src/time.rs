//! UTC milliseconds in, Asia/Ulaanbaatar (fixed UTC+8, no DST) out.

const OFFSET_MS: i64 = 8 * 3_600_000;

// Howard Hinnant's civil calendar algorithms.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
pub fn parse_utc(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let num = |range: std::ops::Range<usize>| s.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let ms = match s.get(20..) {
        Some(frac) if !frac.is_empty() => format!("{frac:0<3}").get(..3)?.parse().ok()?,
        _ => 0,
    };
    let days = days_from_civil(y, m, d);
    Some(((days * 86_400 + h * 3600 + min * 60 + sec) * 1000) + ms)
}

/// `YYYY-MM-DD-HH-MM` in local time.
pub fn stamp(utc_ms: i64) -> String {
    if utc_ms == i64::MIN {
        return String::new();
    }
    let secs = (utc_ms + OFFSET_MS).div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}-{:02}-{:02}", t / 3600, t / 60 % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_to_ulaanbaatar() {
        let ms = parse_utc("2026-12-31T16:59:05.5Z").unwrap();
        assert_eq!(stamp(ms), "2027-01-01-00-59");
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("yesterday"), None);
    }
}
