//! The one timestamp shape the agents write, `2026-11-06T05:22:58.650Z`,
//! read without a date library.

/// Epoch seconds of an RFC 3339 UTC time (`…Z`, fraction optional); `None`
/// for anything else.
pub fn parse_iso(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || !s.ends_with('Z')
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// Epoch milliseconds of the same shape: a request takes seconds, so its
/// length needs the fraction `parse_iso` drops.
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let secs = parse_iso(s)?;
    let frac = s.get(19..s.len() - 1).unwrap_or("");
    let ms = match frac.strip_prefix('.') {
        Some(d) if !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) => {
            let d = format!("{d:0<3}");
            d[..3].parse::<u64>().ok()?
        }
        _ => 0,
    };
    Some(secs * 1000 + ms)
}

/// The same shape back from epoch seconds, `2026-11-06T05:22:58Z`.
pub fn iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_it_reads() {
        for t in ["2026-11-06T05:22:58Z", "2024-02-29T23:59:59Z", "1970-01-01T00:00:00Z", "2100-03-01T12:00:00Z"] {
            assert_eq!(iso(parse_iso(t).unwrap()), t);
        }
    }

    #[test]
    fn reads_milliseconds() {
        assert_eq!(parse_iso_ms("2026-11-06T05:22:58.650Z"), parse_iso("2026-11-06T05:22:58Z").map(|s| s * 1000 + 650));
        assert_eq!(parse_iso_ms("2026-11-06T05:22:58.6Z"), parse_iso("2026-11-06T05:22:58Z").map(|s| s * 1000 + 600));
        assert_eq!(parse_iso_ms("2026-11-06T05:22:58Z"), parse_iso("2026-11-06T05:22:58Z").map(|s| s * 1000));
    }

    #[test]
    fn reads_the_agents_timestamps() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-11-06T05:22:58.650Z"), Some(1_793_942_578));
        assert_eq!(parse_iso("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(parse_iso("2026-11-06 05:22:58"), None);
        assert_eq!(parse_iso("nonsense"), None);
    }
}
