//! Turns numbers, times and reported strings into the short texts the view
//! shows, within the lengths the view schema allows.

use chrono::{Local, LocalResult, TimeZone};

use crate::words::Words;

/// What a cell shows when there is nothing to show.
pub const NONE: &str = "—";

/// A token count in at most five characters: `999`, `12.3K`, `4.5M`, `1.2B`.
pub fn tokens(count: u64) -> String {
    const STEPS: [(f64, &str); 3] = [(1e9, "B"), (1e6, "M"), (1e3, "K")];
    let value = count as f64;
    for (step, suffix) in STEPS {
        if value >= step {
            let scaled = value / step;
            return if scaled >= 100.0 {
                format!("{scaled:.0}{suffix}")
            } else {
                format!("{scaled:.1}{suffix}")
            };
        }
    }
    count.to_string()
}

/// A whole number with thousands separators: `12,345`.
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// A dollar amount: `$12.34`, `<$0.01` for a positive amount below a cent.
/// `approximate` marks an amount priced partly from estimates.
pub fn usd(amount: f64, approximate: bool) -> String {
    let mark = if approximate { "≈" } else { "" };
    if amount > 0.0 && amount < 0.01 {
        format!("{mark}<$0.01")
    } else if amount >= 1000.0 {
        format!("{mark}${}", count(amount.round() as u64))
    } else {
        format!("{mark}${amount:.2}")
    }
}

/// A ratio between 0 and 1 as a percentage with one decimal: `73.4%`.
pub fn ratio(value: f64) -> String {
    format!("{:.1}%", (value * 100.0).clamp(0.0, 100.0))
}

/// A percentage between 0 and 100, whole: `73%`.
pub fn percent(value: f64) -> String {
    format!("{:.0}%", value.clamp(0.0, 100.0))
}

/// A speed in tokens per second: `84.2`, or `1,234` from a thousand up.
pub fn speed(value: f64) -> String {
    if value >= 1000.0 {
        count(value.round() as u64)
    } else {
        format!("{value:.1}")
    }
}

/// A time in the user's time zone, `MM-DD HH:MM`; `None` for a time the
/// clock cannot show.
pub fn local_time(epoch_ms: i64) -> Option<String> {
    match Local.timestamp_millis_opt(epoch_ms) {
        LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => {
            Some(time.format("%m-%d %H:%M").to_string())
        }
        LocalResult::None => None,
    }
}

/// The length of a quota window: `30 min`, `5 h`, `7 d` (`5 小时` in Chinese).
pub fn window_length(minutes: u64, words: &Words) -> String {
    const DAY: u64 = 24 * 60;
    let (value, unit) = if minutes >= DAY && minutes.is_multiple_of(DAY) {
        (minutes / DAY, words.days)
    } else if minutes >= 60 && minutes.is_multiple_of(60) {
        (minutes / 60, words.hours)
    } else {
        (minutes, words.minutes)
    };
    format!("{value} {unit}")
}

/// A reported string fit for a single-line field: control characters become
/// spaces, runs of white space become one, and a text longer than `limit`
/// characters ends in `…`. Blank text answers `None`.
pub fn line(text: &str, limit: usize) -> Option<String> {
    let mut cleaned = String::with_capacity(text.len().min(limit * 4));
    let mut space = false;
    for character in text.chars() {
        if character.is_control() || character.is_whitespace() {
            space = !cleaned.is_empty();
            continue;
        }
        if space {
            cleaned.push(' ');
            space = false;
        }
        cleaned.push(character);
    }
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.chars().count() > limit {
        let mut cut: String = cleaned.chars().take(limit.saturating_sub(1)).collect();
        cut.truncate(cut.trim_end().len());
        cut.push('…');
        return Some(cut);
    }
    Some(cleaned)
}

/// [`line`], or `—` for blank text.
pub fn cell(text: &str, limit: usize) -> String {
    line(text, limit).unwrap_or_else(|| NONE.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::for_language;

    #[test]
    fn token_counts_are_compact() {
        assert_eq!(tokens(0), "0");
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(1_000), "1.0K");
        assert_eq!(tokens(12_345), "12.3K");
        assert_eq!(tokens(123_456), "123K");
        assert_eq!(tokens(4_560_000), "4.6M");
        assert_eq!(tokens(1_200_000_000), "1.2B");
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn dollars_show_cents_and_tiny_amounts() {
        assert_eq!(usd(0.0, false), "$0.00");
        assert_eq!(usd(0.004, false), "<$0.01");
        assert_eq!(usd(12.345, true), "≈$12.35");
        assert_eq!(usd(1234.4, false), "$1,234");
    }

    #[test]
    fn percentages_stay_in_range() {
        assert_eq!(ratio(0.7345), "73.5%");
        assert_eq!(ratio(1.5), "100.0%");
        assert_eq!(percent(72.6), "73%");
        assert_eq!(percent(-3.0), "0%");
        assert_eq!(speed(84.24), "84.2");
        assert_eq!(speed(1234.0), "1,234");
    }

    #[test]
    fn window_lengths_pick_the_largest_whole_unit() {
        let en = for_language("en");
        let zh = for_language("zh-Hans");
        assert_eq!(window_length(300, en), "5 h");
        assert_eq!(window_length(10_080, en), "7 d");
        assert_eq!(window_length(90, en), "90 min");
        assert_eq!(window_length(300, zh), "5 小时");
    }

    #[test]
    fn lines_drop_control_characters_and_cut_long_text() {
        assert_eq!(
            line("  a\tb\n\u{1b}[31mc  ", 20).as_deref(),
            Some("a b [31mc")
        );
        assert_eq!(line(" \n\t", 20), None);
        assert_eq!(line("abcdefgh", 5).as_deref(), Some("abcd…"));
        assert_eq!(line("ab cdefg", 4).as_deref(), Some("ab…"));
        assert_eq!(cell("", 10), "—");
    }

    #[test]
    fn local_times_have_month_day_and_minutes() {
        let shown = local_time(1_764_000_000_000).expect("a valid time");
        assert_eq!(shown.len(), "11-24 16:00".len());
        assert_eq!(&shown[2..3], "-");
        assert_eq!(&shown[8..9], ":");
    }
}
