//! The big clock's two lines, as retrobox-overlay's: the time with seconds and the date under it,
//! with the day and month names (and each language's date format) of the greeter's language.
//! And how long the machine has slept, to tell a resume.

use chrono::{DateTime, Local};
use nix::sys::time::TimeValLike;
use nix::time::{clock_gettime, ClockId};
use std::time::Duration;

/// The time's format by default (the overlay's).
pub const TIME_FORMAT: &str = "%H:%M:%S";

/// Language -> the locale of its main country and its date format: retrobox-overlay's
/// (`clock-date-format` in its i18n/*.ftl).
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "en_US", "%A, %B %-d, %Y"),
    ("es", "es_ES", "%A, %-d de %B de %Y"),
    ("ca", "ca_ES", "%A, %-d %B de %Y"),
    ("gl", "gl_ES", "%A, %-d de %B de %Y"),
    ("eu", "eu_ES", "%A, %Y.eko %Bren %-da"),
    ("pt", "pt_PT", "%A, %-d de %B de %Y"),
    ("fr", "fr_FR", "%A %-d %B %Y"),
    ("it", "it_IT", "%A %-d %B %Y"),
    ("de", "de_DE", "%A, %-d. %B %Y"),
    ("nl", "nl_NL", "%A %-d %B %Y"),
    ("pl", "pl_PL", "%A, %-d %B %Y"),
    ("ru", "ru_RU", "%A, %-d %B %Y"),
];

pub struct Clock {
    time_format: String,
    date_format: String,
    locale: chrono::Locale,
}

impl Clock {
    /// `language`: `es`, `es_ES`, `es_ES.UTF-8`... (the config's `lang`, else the environment's).
    /// Empty formats: the language's.
    pub fn new(time_format: &str, date_format: &str, language: &str) -> Self {
        let base = language.split(['.', '@']).next().unwrap_or_default();
        let code = base.get(..2).unwrap_or("en").to_ascii_lowercase();
        let known = LANGUAGES.iter().find(|(c, ..)| *c == code).unwrap_or(&LANGUAGES[0]);
        let locale = chrono::Locale::try_from(base)
            .or_else(|_| chrono::Locale::try_from(known.1))
            .unwrap_or(chrono::Locale::POSIX);
        let or = |format: &str, default: &str| if format.is_empty() { default.to_owned() } else { format.to_owned() };
        Self { time_format: or(time_format, TIME_FORMAT), date_format: or(date_format, known.2), locale }
    }

    /// The time and the date now.
    pub fn now(&self) -> (String, String) {
        self.lines(&Local::now())
    }

    /// The time and the date at `now`, the date capitalised ("Miércoles, 4 de noviembre…").
    pub fn lines(&self, now: &DateTime<Local>) -> (String, String) {
        let format = |pattern: &str| now.format_localized(pattern, self.locale).to_string();
        let date = format(&self.date_format);
        let mut chars = date.chars();
        let date = chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default();
        (format(&self.time_format), date)
    }
}

/// How far CLOCK_BOOTTIME and CLOCK_REALTIME are ahead of CLOCK_MONOTONIC (which stops while the
/// machine sleeps), added: it grows with every suspend in which either of them goes on. Both,
/// because the Switch's L4T kernel does not move CLOCK_BOOTTIME on a suspend (nx-debian's
/// power-button found that out); the real-time clock is set from the RTC at the resume.
/// Only its jumps mean anything: a step of the clock is a false alarm at worst.
pub fn suspended_total() -> Duration {
    let nanos = |c| clock_gettime(c).map(|t| t.num_nanoseconds()).unwrap_or(0);
    let mono = nanos(ClockId::CLOCK_MONOTONIC);
    let gap = (nanos(ClockId::CLOCK_BOOTTIME) - mono) + (nanos(ClockId::CLOCK_REALTIME) - mono);
    Duration::from_nanos(gap.max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn the_overlays_formats_in_the_language() {
        let moment = Local.with_ymd_and_hms(2026, 11, 4, 9, 5, 7).unwrap();
        let es = Clock::new("", "", "es_ES.UTF-8");
        assert_eq!(es.lines(&moment), ("09:05:07".into(), "Miércoles, 4 de noviembre de 2026".into()));
        assert_eq!(Clock::new("", "", "en").lines(&moment).1, "Wednesday, November 4, 2026");
        assert_eq!(Clock::new("%H:%M", "%d/%m", "xx").lines(&moment), ("09:05".into(), "04/11".into()));
    }

    #[test]
    fn suspended_total_does_not_jump_without_a_suspend() {
        // three clocks read one after another differ by nanoseconds, not by a resume's seconds
        let a = suspended_total();
        let b = suspended_total();
        let d = b.abs_diff(a);
        assert!(d < Duration::from_millis(100), "{d:?}");
        assert!(a > Duration::ZERO, "the real-time clock is ahead of the monotonic one");
    }
}
