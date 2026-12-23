//! RomM's timestamps, read and written.

use std::time::{Duration, SystemTime};

/// A RomM timestamp — RFC 3339, with or without fraction and offset — as a point in time.
///
/// Written out rather than pulled in from a date crate because this is all of it: RomM sends one
/// format, and what the sync needs is to order it against a file's modification time.
pub fn parse_timestamp(s: &str) -> Option<SystemTime> {
    let s = s.trim();
    let date = s.get(..10)?;
    let rest = s.get(10..)?.strip_prefix(['T', 't', ' '])?;
    let time = rest.get(..8)?;
    let mut zone = rest.get(8..)?;

    let mut date_parts = date.split('-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (date_parts.next()??, date_parts.next()??, date_parts.next()??);
    let mut time_parts = time.split(':').map(|p| p.parse::<i64>().ok());
    let (hour, minute, second) = (time_parts.next()??, time_parts.next()??, time_parts.next()??);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut nanos = 0u32;
    if let Some(fraction) = zone.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let padded = format!("{:0<9}", &fraction[..digits.min(9)]);
        nanos = padded.parse().ok()?;
        zone = &fraction[digits..];
    }
    let offset = match zone {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let (hh, mm) = zone[1..].split_once(':').unwrap_or((zone.get(1..3)?, zone.get(3..).unwrap_or("0")));
            sign * (hh.parse::<i64>().ok()? * 3600 + mm.parse::<i64>().ok()? * 60)
        }
    };

    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    let seconds = u64::try_from(seconds).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos))
}

/// A point in time as RomM takes one: RFC 3339 in UTC, to the second — `2026-07-01T10:00:00Z`.
pub fn format_timestamp(t: SystemTime) -> String {
    format!("{}Z", format_timestamp_no_zone(t))
}

/// [`format_timestamp`] to the microsecond, as RomM keeps its own times:
/// `2026-07-01T10:00:00.250000Z`. Only the stand-in server writes a time in this form — a real
/// RomM's are read, never made here.
#[cfg(test)]
pub fn format_timestamp_precise(t: SystemTime) -> String {
    let micros = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.subsec_micros());
    format!("{}.{micros:06}Z", format_timestamp_no_zone(t))
}

/// [`format_timestamp`] without the zone: `2026-07-01T10:00:00`.
pub fn format_timestamp_no_zone(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The inverse of [`days_from_civil`] — Howard Hinnant's `civil_from_days`.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// Days since 1970-01-01 for a proleptic Gregorian date — Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_written_reads_back_as_the_same_instant() {
        for secs in [0u64, 951_782_400, 1_782_900_000, 4_102_444_799] {
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            assert_eq!(parse_timestamp(&format_timestamp(t)), Some(t), "{}", format_timestamp(t));
        }
        assert_eq!(format_timestamp(SystemTime::UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn timestamps_parse_with_any_offset_and_precision() {
        let utc = parse_timestamp("2026-06-29T13:48:43Z").unwrap();
        assert_eq!(utc.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_782_740_923);
        assert_eq!(parse_timestamp("2026-06-29T13:48:43+00:00"), Some(utc));
        assert_eq!(parse_timestamp("2026-06-29T15:48:43+02:00"), Some(utc));
        assert_eq!(parse_timestamp("2026-06-29 13:48:43"), Some(utc));
        let precise = parse_timestamp("2026-06-29T13:48:43.250000+00:00").unwrap();
        assert_eq!(precise.duration_since(utc).unwrap(), Duration::from_millis(250));
    }

    #[test]
    fn a_timestamp_that_is_not_one_is_none() {
        assert_eq!(parse_timestamp(""), None);
        assert_eq!(parse_timestamp("yesterday"), None);
        assert_eq!(parse_timestamp("2026-13-01T00:00:00Z"), None);
    }
}
