//! How message metadata reads in the window: what `catmail_core::display` doesn't say,
//! the times on the user's clock and the list's day headings.

use std::time::Duration;

use jiff::civil::{Date, Weekday};
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

use catmail_core::Address;

use crate::i18n::Text;

/// What reads the same as in the CLI.
pub use catmail_core::display::{addresses, sender, size};

/// The names alone (addresses where there is no name), in a list: `Bob, Carol`.
pub fn names<'a>(list: impl IntoIterator<Item = &'a Address>) -> Text {
    Text::list(list.into_iter().map(catmail_core::display::name))
}

/// The subject, or a placeholder for none (or only spaces).
pub fn subject(subject: Option<&str>) -> Text {
    match subject.map(str::trim) {
        Some(subject) if !subject.is_empty() => subject.into(),
        _ => Text::key("format.no_subject"),
    }
}

/// The user's clock: the time zone, and 12- or 24-hour time. The CLI keeps the system's
/// zone and 24-hour time, which scripts can read.
#[derive(Debug, Clone, PartialEq)]
pub struct Clock {
    pub zone: TimeZone,
    pub hours: Hours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hours {
    /// `14:05`.
    TwentyFour,
    /// `2:05 PM`.
    Twelve,
}

/// The zone a platform names: a tz database name (`Europe/Berlin`), or an offset from
/// GMT (`GMT+01:00`, as Android names one where the database has none); else the zone
/// the C library reads.
pub fn zone(name: &str) -> TimeZone {
    TimeZone::get(name)
        .ok()
        .or_else(|| offset_zone(name))
        .unwrap_or_else(TimeZone::system)
}

fn offset_zone(name: &str) -> Option<TimeZone> {
    let offset = name.strip_prefix("GMT")?;
    let sign = match offset.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = offset[1..].split_once(':')?;
    let (hours, minutes): (i32, i32) = (hours.parse().ok()?, minutes.parse().ok()?);
    if !(0..60).contains(&minutes) {
        return None;
    }
    let offset = jiff::tz::Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()?;
    Some(TimeZone::fixed(offset))
}

/// The time of day, as a list row shows it under its day's heading: `14:05`, or `2:05 PM`
/// in the language's order. `None` for no time.
pub fn time(timestamp: Option<i64>, clock: &Clock) -> Option<Text> {
    let t = zoned(timestamp, &clock.zone)?;
    Some(time_of_day(&t, clock.hours))
}

/// A date and time in full, as the reader's header and the outbox show it:
/// `2026-10-19 14:05`. `None` for no time.
pub fn date(timestamp: Option<i64>, clock: &Clock) -> Option<Text> {
    let t = zoned(timestamp, &clock.zone)?;
    Some(match clock.hours {
        Hours::TwentyFour => t.strftime("%Y-%m-%d %H:%M").to_string().into(),
        Hours::Twelve => Text::key("format.date_time")
            .arg("date", t.strftime("%Y-%m-%d").to_string())
            .arg("time", time_of_day(&t, Hours::Twelve)),
    })
}

fn time_of_day(t: &ZonedDateTime, hours: Hours) -> Text {
    match hours {
        Hours::TwentyFour => t.strftime("%H:%M").to_string().into(),
        Hours::Twelve => Text::key("format.time_12h")
            .arg("time", t.strftime("%-I:%M").to_string())
            .arg(
                "period",
                Text::key(if t.hour() < 12 {
                    "format.am"
                } else {
                    "format.pm"
                }),
            ),
    }
}

/// The local calendar as of one moment, to put many rows under day headings with one
/// look at the clock. Another zone, or another day come, is another calendar: the rows
/// are grouped again.
#[derive(Debug, Clone, PartialEq)]
pub struct Calendar {
    tz: TimeZone,
    today: Date,
}

impl Calendar {
    pub fn now(zone: &TimeZone) -> Self {
        Self::at(&ZonedDateTime::now().with_time_zone(zone.clone()))
    }

    pub fn at(now: &ZonedDateTime) -> Self {
        Self {
            tz: now.time_zone().clone(),
            today: now.date(),
        }
    }

    /// The local day `timestamp` falls on.
    pub fn day(&self, timestamp: Option<i64>) -> Option<Date> {
        zoned(timestamp, &self.tz).map(|t| t.date())
    }

    /// The heading over a day's rows: `Today`, `Yesterday`, the weekday and date this
    /// year (`Monday, October 12`), with the year before that (`October 12, 2025`). Rows
    /// without a date go under `No date`.
    pub fn heading(&self, day: Option<Date>) -> Text {
        let Some(day) = day else {
            return Text::key("format.no_date");
        };
        if day == self.today {
            return Text::key("format.today");
        }
        if self.today.yesterday().is_ok_and(|y| y == day) {
            return Text::key("format.yesterday");
        }
        let date = |key| {
            Text::key(key)
                .arg("month", Text::key(MONTHS[day.month() as usize - 1]))
                .arg("day", day.day())
        };
        if day.year() == self.today.year() {
            date("format.day_same_year").arg("weekday", Text::key(weekday(day.weekday())))
        } else {
            date("format.day_other_year").arg("year", day.year())
        }
    }
}

/// A month, as a date reads it: `October` in English, `10` where the number goes before
/// `月`.
const MONTHS: [&str; 12] = [
    "month.1", "month.2", "month.3", "month.4", "month.5", "month.6", "month.7", "month.8",
    "month.9", "month.10", "month.11", "month.12",
];

fn weekday(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "weekday.monday",
        Weekday::Tuesday => "weekday.tuesday",
        Weekday::Wednesday => "weekday.wednesday",
        Weekday::Thursday => "weekday.thursday",
        Weekday::Friday => "weekday.friday",
        Weekday::Saturday => "weekday.saturday",
        Weekday::Sunday => "weekday.sunday",
    }
}

/// How long until the next day starts in `zone`, when the day headings change; `None`
/// past the last day jiff counts.
pub fn until_tomorrow(zone: &TimeZone) -> Option<Duration> {
    until_tomorrow_from(&ZonedDateTime::now().with_time_zone(zone.clone()))
}

fn until_tomorrow_from(now: &ZonedDateTime) -> Option<Duration> {
    let tomorrow = now.tomorrow().and_then(|t| t.start_of_day()).ok()?;
    Duration::try_from(tomorrow.duration_since(now)).ok()
}

fn zoned(timestamp: Option<i64>, tz: &TimeZone) -> Option<ZonedDateTime> {
    let t = Timestamp::from_second(timestamp?).ok()?;
    Some(t.to_zoned_datetime(tz.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(rfc3339: &str) -> i64 {
        rfc3339.parse::<Timestamp>().unwrap().as_second()
    }

    fn clock(hours: i8, clock: Hours) -> Clock {
        Clock {
            zone: TimeZone::fixed(jiff::tz::offset(hours)),
            hours: clock,
        }
    }

    fn plain(text: &str) -> Option<Text> {
        Some(text.into())
    }

    fn twelve(time: &str, period: &'static str) -> Text {
        Text::key("format.time_12h")
            .arg("time", time)
            .arg("period", Text::key(period))
    }

    #[test]
    fn times_follow_the_users_clock() {
        let beijing = clock(8, Hours::TwentyFour);
        let afternoon = Some(at("2026-10-19T14:05:00+08:00"));
        assert_eq!(time(afternoon, &beijing), plain("14:05"));
        assert_eq!(date(afternoon, &beijing), plain("2026-10-19 14:05"));
        let hours12 = clock(8, Hours::Twelve);
        assert_eq!(time(afternoon, &hours12), Some(twelve("2:05", "format.pm")));
        assert_eq!(
            date(afternoon, &hours12),
            Some(
                Text::key("format.date_time")
                    .arg("date", "2026-10-19")
                    .arg("time", twelve("2:05", "format.pm"))
            )
        );
        assert_eq!(
            time(Some(at("2026-10-19T00:30:00+08:00")), &hours12),
            Some(twelve("12:30", "format.am"))
        );
        assert_eq!(
            time(Some(at("2026-10-19T09:07:00+08:00")), &beijing),
            plain("09:07")
        );
        assert_eq!(date(None, &hours12), None);
    }

    #[test]
    fn times_are_in_the_users_zone() {
        // One moment, in Berlin's summer time and in Beijing: another day there.
        let moment = Some(at("2026-10-19T19:30:00Z"));
        assert_eq!(time(moment, &clock(2, Hours::TwentyFour)), plain("21:30"));
        assert_eq!(
            date(moment, &clock(8, Hours::TwentyFour)),
            plain("2026-10-20 03:30")
        );
    }

    #[test]
    fn zones_are_found_by_the_names_platforms_give() {
        let moment = at("2026-10-19T12:00:00Z");
        let offset = |name: &str| {
            let t = Timestamp::from_second(moment).unwrap();
            zone(name).to_offset(t).seconds()
        };
        assert_eq!(offset("Asia/Shanghai"), 8 * 3600);
        assert_eq!(offset("Europe/Berlin"), 2 * 3600, "summer time");
        assert_eq!(offset("GMT+01:00"), 3600);
        assert_eq!(offset("GMT-05:30"), -(5 * 3600 + 30 * 60));
        assert_eq!(offset_zone("GMT+1"), None);
        assert_eq!(offset_zone("GMT+01:75"), None);
        assert_eq!(zone("Not/AZone"), TimeZone::system());
    }

    #[test]
    fn day_headings_depend_on_how_long_ago() {
        let tz = TimeZone::fixed(jiff::tz::offset(8));
        let now: ZonedDateTime = "2026-10-19T15:00:00+08:00[+08:00]".parse().unwrap();
        let calendar = Calendar::at(&now);
        assert_eq!(calendar.tz, tz);
        let day = |s| calendar.heading(calendar.day(Some(at(s))));
        let date = |weekday, month, day: i8| {
            Text::key("format.day_same_year")
                .arg("month", Text::key(month))
                .arg("day", day)
                .arg("weekday", Text::key(weekday))
        };
        assert_eq!(day("2026-10-19T01:30:00+08:00"), Text::key("format.today"));
        // Still the 18th in UTC+8, though the 19th in UTC: the day is the local one.
        assert_eq!(day("2026-10-18T15:59:00Z"), Text::key("format.yesterday"));
        assert_eq!(day("2026-10-18T16:01:00Z"), Text::key("format.today"));
        assert_eq!(
            day("2026-10-17T23:59:00+08:00"),
            date("weekday.saturday", "month.10", 17)
        );
        assert_eq!(
            day("2026-01-01T00:00:00+08:00"),
            date("weekday.thursday", "month.1", 1)
        );
        assert_eq!(
            day("2025-12-31T09:00:00+08:00"),
            Text::key("format.day_other_year")
                .arg("month", Text::key("month.12"))
                .arg("day", 31i8)
                .arg("year", 2025i16)
        );
        assert_eq!(
            calendar.heading(calendar.day(None)),
            Text::key("format.no_date")
        );
    }

    #[test]
    fn the_next_day_starts_at_local_midnight() {
        let until = |now: &str| until_tomorrow_from(&now.parse().unwrap()).unwrap();
        assert_eq!(
            until("2026-10-19T23:59:30+08:00[+08:00]"),
            Duration::from_secs(30)
        );
        assert_eq!(
            until("2026-10-19T00:00:00-05:00[-05:00]"),
            Duration::from_secs(24 * 3600)
        );
    }
}
