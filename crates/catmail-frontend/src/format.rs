//! Formats message metadata, local times, and day headings for the GUI, extending
//! `catmail_core::display`.

use std::time::Duration;

use jiff::civil::{Date, Weekday};
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

use catmail_core::Address;

use crate::i18n::Text;

/// Re-exported formatters shared with the CLI.
pub use catmail_core::display::{addresses, sender, size};

/// Joins display names (falling back to email addresses when a name is missing), such as
/// `Bob, Carol`.
pub fn names<'a>(list: impl IntoIterator<Item = &'a Address>) -> Text {
    Text::list(list.into_iter().map(catmail_core::display::name))
}

/// Returns the trimmed subject, or a placeholder when it is missing or blank.
pub fn subject(subject: Option<&str>) -> Text {
    match subject.map(str::trim) {
        Some(subject) if !subject.is_empty() => subject.into(),
        _ => Text::key("format.no_subject"),
    }
}

/// User clock preferences (time zone and 12- or 24-hour format). The CLI always uses the
/// system zone and 24-hour time for script compatibility.
#[derive(Debug, Clone, PartialEq)]
pub struct Clock {
    pub zone: TimeZone,
    pub hours: Hours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hours {
    /// 24-hour format, such as `14:05`.
    TwentyFour,
    /// 12-hour format, such as `2:05 PM`.
    Twelve,
}

/// Resolves a platform time zone name: an IANA tz database name (`Europe/Berlin`) or a
/// `GMT+HH:MM` offset (as Android reports when absent from the database), falling back to
/// the system zone.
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

/// Formats the time of day for a list row under its day heading (e.g. `14:05` or `2:05 PM`
/// in locale order), or `None` if `timestamp` is missing.
pub fn time(timestamp: Option<i64>, clock: &Clock) -> Option<Text> {
    let t = zoned(timestamp, &clock.zone)?;
    Some(time_of_day(&t, clock.hours))
}

/// Formats a full date and time for the reader header and outbox (e.g. `2026-10-19 14:05`),
/// or `None` if `timestamp` is missing.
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

/// Snapshot of the local calendar at a single moment for grouping rows under day headings.
/// Recreate it when the time zone changes or midnight passes.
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

    /// Returns the local calendar date for `timestamp`.
    pub fn day(&self, timestamp: Option<i64>) -> Option<Date> {
        zoned(timestamp, &self.tz).map(|t| t.date())
    }

    /// Returns the short date shown in the trailing column of a list row: `Today` for
    /// today's messages, otherwise the day and short month (with the year when it differs).
    pub fn list_date(&self, timestamp: Option<i64>) -> Option<Text> {
        let day = self.day(timestamp)?;
        if day == self.today {
            return Some(Text::key("format.today"));
        }
        let month = Text::key(SHORT_MONTHS[day.month() as usize - 1]);
        let date = if day.year() == self.today.year() {
            Text::key("format.day_short")
        } else {
            Text::key("format.day_short_other_year")
        };
        let date = date.arg("day", day.day()).arg("month", month);
        Some(if day.year() == self.today.year() {
            date
        } else {
            date.arg("year", day.year())
        })
    }

    /// Returns the day heading for a group of rows: `Today`, `Yesterday`,
    /// `Monday, October 12` (current year), `October 12, 2025` (other years), or `No date`.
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

/// Translation keys for months (`October` in English, or `10` before `月` in CJK formats).
const MONTHS: [&str; 12] = [
    "month.1", "month.2", "month.3", "month.4", "month.5", "month.6", "month.7", "month.8",
    "month.9", "month.10", "month.11", "month.12",
];

/// Translation keys for short month names in list dates (`Dec`, `12月`).
const SHORT_MONTHS: [&str; 12] = [
    "month.short.1",
    "month.short.2",
    "month.short.3",
    "month.short.4",
    "month.short.5",
    "month.short.6",
    "month.short.7",
    "month.short.8",
    "month.short.9",
    "month.short.10",
    "month.short.11",
    "month.short.12",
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

/// Returns the duration until midnight in `zone`, when day headings need refreshing, or
/// `None` if past jiff's maximum date.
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
        // Same UTC instant maps to 21:30 in Berlin (CEST) and 03:30 the next day in Beijing.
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
        // 15:59 UTC is 23:59 on the 18th in UTC+8; headings use local calendar days.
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

    #[test]
    fn list_date_is_today_or_day_and_short_month() {
        let ts: Timestamp = "2026-12-22T12:00:00+08:00".parse().unwrap();
        let now = ts.to_zoned_datetime(TimeZone::fixed(
            jiff::tz::Offset::from_seconds(8 * 3600).unwrap(),
        ));
        let calendar = Calendar::at(&now);
        let at = |s: &str| Some(s.parse::<Timestamp>().unwrap().as_second());
        assert_eq!(
            calendar.list_date(at("2026-12-22T01:00:00+08:00")),
            Some(Text::key("format.today"))
        );
        assert_eq!(
            calendar.list_date(at("2026-12-20T01:00:00+08:00")),
            Some(
                Text::key("format.day_short")
                    .arg("day", 20)
                    .arg("month", Text::key("month.short.12"))
            )
        );
        assert_eq!(
            calendar.list_date(at("2025-01-05T01:00:00+08:00")),
            Some(
                Text::key("format.day_short_other_year")
                    .arg("day", 5)
                    .arg("month", Text::key("month.short.1"))
                    .arg("year", 2025)
            )
        );
        assert_eq!(calendar.list_date(None), None);
    }
}
