//! When reminders go out: at 8:00 in each person's own timezone (plan,
//! section 8). Times are compared after converting the instant to local
//! time, which is always unambiguous, so DST changes need no special case:
//! on the day the clocks move, 8:00 local is simply an hour earlier or later
//! in UTC.

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;

/// The local hour reminders and the digest are sent at.
pub const SEND_HOUR: u32 = 8;

/// An IANA zone name, if it is one.
pub fn zone(name: Option<&str>) -> Option<Tz> {
    name.map(str::trim).filter(|n| !n.is_empty()).and_then(|n| n.parse::<Tz>().ok())
}

/// A person's zone: their own, else the workspace's, else UTC. A missing or
/// unknown name falls through to the next.
pub fn person_zone(user_tz: Option<&str>, workspace_tz: Option<&str>) -> Tz {
    zone(user_tz).or_else(|| zone(workspace_tz)).unwrap_or(Tz::UTC)
}

/// The day whose send slot (`hour`:00 local) is the latest one at or before
/// `now`: today from that hour on, yesterday before it.
///
/// A program that was closed for days and opens at 07:00 therefore catches
/// up with yesterday's overdue reminders at once, and sends today's at
/// 08:00 (the reminders module sends "due tomorrow" and the digest only from
/// 8:00 on the day itself). Older missed slots are not sent: catch-up is one
/// slot, never a flood.
pub fn slot_day(now: DateTime<Utc>, tz: Tz, hour: u32) -> NaiveDate {
    let local = now.with_timezone(&tz);
    let date = local.date_naive();
    let at = NaiveTime::from_hms_opt(hour.min(23), 0, 0).expect("valid hour");
    if local.time() >= at { date } else { date.pred_opt().unwrap_or(date) }
}

/// The UTC instant of `day`'s slot in `tz`. In the rare zone where the hour
/// does not exist that day (a DST gap at that hour), the first instant
/// after the gap.
pub fn slot_instant(day: NaiveDate, tz: Tz, hour: u32) -> DateTime<Utc> {
    use chrono::TimeZone;
    let mut t = day.and_hms_opt(hour.min(23), 0, 0).expect("valid hour");
    for _ in 0..4 {
        if let Some(dt) = tz.from_local_datetime(&t).earliest() {
            return dt.with_timezone(&Utc);
        }
        t += chrono::Duration::minutes(30);
    }
    tz.from_utc_datetime(&t).with_timezone(&Utc)
}

/// An instant as the log stores times: UTC with milliseconds.
pub fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Parses an ISO 8601 / RFC 3339 instant.
pub fn parse_iso(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc))
}

/// `YYYY-MM-DD` of a stored date or date-time, or None.
pub fn date_part(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn falls_back_from_person_to_workspace_to_utc() {
        assert_eq!(person_zone(Some("Asia/Kolkata"), Some("Europe/London")), chrono_tz::Asia::Kolkata);
        assert_eq!(person_zone(None, Some("Europe/London")), chrono_tz::Europe::London);
        assert_eq!(person_zone(Some("Mars/Olympus"), Some("Europe/London")), chrono_tz::Europe::London);
        assert_eq!(person_zone(Some(""), None), Tz::UTC);
        assert_eq!(person_zone(None, Some("nonsense")), Tz::UTC);
    }

    #[test]
    fn the_slot_turns_at_eight_local() {
        let ny = chrono_tz::America::New_York;
        // 12 March 2027 is EST (UTC-5): 8:00 local is 13:00 UTC.
        assert_eq!(slot_day(utc("2027-03-12T12:59:00Z"), ny, 8), d("2027-03-11"));
        assert_eq!(slot_day(utc("2027-03-12T13:00:00Z"), ny, 8), d("2027-03-12"));
        // 14 March 2027 the clocks go forward: 8:00 EDT is 12:00 UTC.
        assert_eq!(slot_day(utc("2027-03-14T11:59:00Z"), ny, 8), d("2027-03-13"));
        assert_eq!(slot_day(utc("2027-03-14T12:00:00Z"), ny, 8), d("2027-03-14"));
        // 7 November 2027 they go back: 8:00 EST is 13:00 UTC again.
        assert_eq!(slot_day(utc("2027-11-07T12:30:00Z"), ny, 8), d("2027-11-06"));
        assert_eq!(slot_day(utc("2027-11-07T13:00:00Z"), ny, 8), d("2027-11-07"));
        // Auckland is a day ahead: 8:00 NZDT on 19 Dec is 19:00 UTC on 18 Dec.
        let akl = chrono_tz::Pacific::Auckland;
        assert_eq!(slot_day(utc("2026-12-18T18:59:00Z"), akl, 8), d("2026-12-18"));
        assert_eq!(slot_day(utc("2026-12-18T19:00:00Z"), akl, 8), d("2026-12-19"));
        // Half-hour zones: 8:00 IST is 02:30 UTC.
        let ist = chrono_tz::Asia::Kolkata;
        assert_eq!(slot_day(utc("2026-12-18T02:29:00Z"), ist, 8), d("2026-12-17"));
        assert_eq!(slot_day(utc("2026-12-18T02:30:00Z"), ist, 8), d("2026-12-18"));
    }

    #[test]
    fn slot_instants_follow_dst() {
        let ny = chrono_tz::America::New_York;
        assert_eq!(slot_instant(d("2027-03-13"), ny, 8), utc("2027-03-13T13:00:00Z"));
        assert_eq!(slot_instant(d("2027-03-14"), ny, 8), utc("2027-03-14T12:00:00Z"));
        let lon = chrono_tz::Europe::London;
        assert_eq!(slot_instant(d("2027-03-27"), lon, 8), utc("2027-03-27T08:00:00Z"));
        assert_eq!(slot_instant(d("2027-03-28"), lon, 8), utc("2027-03-28T07:00:00Z"));
        // A DST gap at the hour itself: 02:00 on 14 March in New York does
        // not exist, so the slot is the first instant after it.
        let t = slot_instant(d("2027-03-14"), ny, 2);
        assert_eq!(t.with_timezone(&ny).naive_local(), d("2027-03-14").and_hms_opt(3, 0, 0).unwrap());
        assert!(ny.from_utc_datetime(&t.naive_utc()).date_naive() == d("2027-03-14"));
    }

    #[test]
    fn reads_dates_and_date_times() {
        assert_eq!(date_part("2027-01-29"), Some(d("2027-01-29")));
        assert_eq!(date_part("2027-01-29T15:00:00Z"), Some(d("2027-01-29")));
        assert_eq!(date_part("29/01/2027"), None);
        assert_eq!(date_part(""), None);
    }
}
