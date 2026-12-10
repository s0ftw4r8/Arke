//! Date and time patterns the user types in Settings › Browsing › Details: a small formatter for
//! the date columns and the places that show the same dates.
//!
//! The tokens are the usual ones, longest first:
//! - `yyyy`, `yy`, `y`: the year (four digits, two, or as many digits as it has)
//! - `MMMM`, `MMM`, `MM`, `M`: the month's name, its short name, or its number
//! - `dddd`, `ddd`, `dd`, `d`: the weekday's name, its short name, or the day's number
//! - `HH`, `H`: the hour on a 24-hour clock
//! - `hh`, `h`: the hour on a 12-hour clock
//! - `mm`, `m`: minutes; `ss`, `s`: seconds
//! - `tt`: AM or PM; `t`: its first letter
//!
//! `\` makes the next character literal, and `'...'` keeps a run of characters as it is (a `''`
//! inside is one quote). Everything else is written as it stands. The month and weekday names are
//! English, as Windows' own custom formats' names follow the locale; a numeric pattern reads the
//! same in every language.

use std::time::SystemTime;

use crate::shell::Shell;

/// The calendar and clock values a pattern is written with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    /// 0 is Sunday, as `SYSTEMTIME::wDayOfWeek` has it.
    pub(crate) weekday: u32,
    pub(crate) hour: u32,
    pub(crate) minute: u32,
    pub(crate) second: u32,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const WEEKDAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// The text the date columns show for `time`: the pattern the user set, or the short or full
/// form the Details setting chose when there is none.
pub(crate) fn time_text(
    shell: &dyn Shell,
    time: SystemTime,
    full: bool,
    pattern: Option<&str>,
) -> String {
    match pattern {
        Some(pattern) if !pattern.trim().is_empty() => shell.format_time_pattern(time, pattern),
        _ if full => shell.format_time(time),
        _ => shell.format_time_short(time),
    }
}

/// `time` with `pattern`, as the columns show it.
pub(crate) fn text(parts: Parts, pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        if ch == '\'' {
            // A quoted run; two quotes inside it are one quote.
            at += 1;
            while at < chars.len() {
                if chars[at] == '\'' {
                    if chars.get(at + 1) == Some(&'\'') {
                        out.push('\'');
                        at += 2;
                        continue;
                    }
                    at += 1;
                    break;
                }
                out.push(chars[at]);
                at += 1;
            }
            continue;
        }
        if ch == '\\' {
            if let Some(next) = chars.get(at + 1) {
                out.push(*next);
            }
            at += 2;
            continue;
        }
        if !ch.is_ascii_alphabetic() {
            out.push(ch);
            at += 1;
            continue;
        }
        let mut run = 1;
        while chars.get(at + run) == Some(&ch) {
            run += 1;
        }
        at += run;
        push_token(&mut out, parts, ch, run);
    }
    out
}

fn push_token(out: &mut String, parts: Parts, token: char, run: usize) {
    match token {
        'y' => {
            let year = u64::try_from(parts.year.max(0)).unwrap_or(0);
            match run {
                1 => push_number(out, year, 1),
                2 => push_number(out, year % 100, 2),
                _ => push_number(out, year, run),
            }
        }
        'M' => match run {
            1 => push_number(out, u64::from(parts.month), 1),
            2 => push_number(out, u64::from(parts.month), 2),
            3 => out.push_str(MONTHS_SHORT[month_index(parts.month)]),
            _ => out.push_str(MONTHS[month_index(parts.month)]),
        },
        'd' => match run {
            1 => push_number(out, u64::from(parts.day), 1),
            2 => push_number(out, u64::from(parts.day), 2),
            3 => out.push_str(WEEKDAYS_SHORT[weekday_index(parts.weekday)]),
            _ => out.push_str(WEEKDAYS[weekday_index(parts.weekday)]),
        },
        'H' => push_number(out, u64::from(parts.hour), run.clamp(1, 2)),
        'h' => {
            let hour = match parts.hour % 12 {
                0 => 12,
                hour => hour,
            };
            push_number(out, u64::from(hour), run.clamp(1, 2));
        }
        'm' => push_number(out, u64::from(parts.minute), run.clamp(1, 2)),
        's' => push_number(out, u64::from(parts.second), run.clamp(1, 2)),
        't' => {
            let (am, pm) = (parts.hour < 12, parts.hour >= 12);
            if am {
                out.push_str(if run >= 2 { "AM" } else { "A" });
            } else if pm {
                out.push_str(if run >= 2 { "PM" } else { "P" });
            }
        }
        // A letter that is not a token is written as it stands, so a pattern copied from
        // somewhere else doesn't lose its words.
        _ => out.extend(std::iter::repeat_n(token, run)),
    }
}

fn month_index(month: u32) -> usize {
    usize::try_from(month.clamp(1, 12) - 1).unwrap_or(0)
}

fn weekday_index(weekday: u32) -> usize {
    usize::try_from(weekday % 7).unwrap_or(0)
}

/// Writes `value` with at least `width` digits.
fn push_number(out: &mut String, value: u64, width: usize) {
    let text = value.to_string();
    for _ in text.len()..width {
        out.push('0');
    }
    out.push_str(&text);
}

/// A fixed date for the Settings page's "Example:" line: Thursday, 31 December 2026, 23:59:58.
pub(crate) fn sample(pattern: &str) -> String {
    text(
        Parts {
            year: 2026,
            month: 12,
            day: 31,
            weekday: 4,
            hour: 23,
            minute: 59,
            second: 58,
        },
        pattern,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_text(pattern: &str) -> String {
        sample(pattern)
    }

    #[test]
    fn the_usual_patterns_read_as_expected() {
        assert_eq!(sample_text("dd.MM.yyyy HH:mm"), "31.12.2026 23:59");
        assert_eq!(sample_text("yyyy-MM-dd HH:mm:ss"), "2026-12-31 23:59:58");
        assert_eq!(sample_text("d.M.yy"), "31.12.26");
        assert_eq!(sample_text("d.M.y"), "31.12.2026");
        assert_eq!(sample_text("dd MMMM yyyy"), "31 December 2026");
        assert_eq!(sample_text("ddd, d MMM yyyy"), "Thu, 31 Dec 2026");
        assert_eq!(sample_text("h:mm tt"), "11:59 PM");
    }

    #[test]
    fn quoted_and_escaped_characters_are_kept() {
        assert_eq!(sample_text("yyyy'年'MM'月'dd'日'"), "2026年12月31日");
        assert_eq!(sample_text(r"dd\/MM\/yyyy"), "31/12/2026");
        assert_eq!(sample_text("'it''s' HH:mm"), "it's 23:59");
    }

    #[test]
    fn an_unknown_letter_is_written_as_it_stands() {
        assert_eq!(sample_text("yyyy QQQ"), "2026 QQQ");
    }

    #[test]
    fn hours_are_twelve_and_twenty_four() {
        let midnight = Parts {
            year: 2026,
            month: 1,
            day: 1,
            weekday: 4,
            hour: 0,
            minute: 5,
            second: 9,
        };
        assert_eq!(text(midnight, "HH:mm"), "00:05");
        assert_eq!(text(midnight, "h:mm tt"), "12:05 AM");
    }
}
