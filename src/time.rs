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

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
pub fn parse_utc(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let b = s.as_bytes();
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |range: std::ops::Range<usize>| {
        let slice = s.get(range)?;
        if !slice.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        slice.parse::<i64>().ok()
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m)
        || !(1..=days_in_month(y, m)).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&min)
        || !(0..=59).contains(&sec)
    {
        return None;
    }
    let ms = if b.len() == 19 {
        0
    } else if b[19] == b'.' && b.len() > 20 {
        let frac = s.get(20..)?;
        if !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        format!("{frac:0<3}").get(..3)?.parse().ok()?
    } else {
        return None;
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

/// Runs `work` and reports how long it took, on stderr so command output stays as it was.
pub fn step<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let out = work();
    eprintln!("⏱ {name}: {:.1}s", start.elapsed().as_secs_f64());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_to_ulaanbaatar() {
        let ms = parse_utc("2026-12-31T16:59:05.5Z").unwrap();
        assert_eq!(stamp(ms), "2027-01-01-00-59");
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert!(parse_utc("2024-02-29T12:00:00.25Z").is_some());
        assert_eq!(parse_utc("2026-02-29T00:00:00Z"), None);
        assert_eq!(parse_utc("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_utc("2026-01-01T24:00:00Z"), None);
        assert_eq!(parse_utc("2026-12-31X16:59:05Z"), None);
        assert_eq!(parse_utc("2026-12-31T16:59:05_5Z"), None);
        assert_eq!(parse_utc("yesterday"), None);
    }
}
