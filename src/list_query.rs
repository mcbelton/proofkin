//! What the web UI's lists ask the server for (#2499): the words of a search, a list of
//! values one of a set, a time to look from or to, and a page's size. Shared by
//! [`crate::runs::search`] and [`crate::audit::search`].

use chrono::{DateTime, Utc};

/// The words of a search, lowercased: a list matches when it has each of them.
pub fn words(q: Option<&str>) -> Vec<String> {
    q.unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect()
}

/// Whether `haystack`, lowercased already, has each of `words`.
pub fn has_words(haystack: &str, words: &[String]) -> bool {
    words.iter().all(|word| haystack.contains(word.as_str()))
}

/// The values `text` lists, separated by commas, each parsed by `parse`: none when it is
/// empty. One that isn't a value is refused, naming the parameter `name` and the values it
/// takes (`names`).
pub fn one_of<T: Copy>(
    name: &str,
    text: Option<&str>,
    names: &[(&str, T)],
) -> Result<Vec<T>, String> {
    let mut values = Vec::new();
    for value in text.unwrap_or_default().split(',').map(str::trim) {
        if value.is_empty() {
            continue;
        }
        let Some((_, parsed)) = names
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(value))
        else {
            let known: Vec<&str> = names.iter().map(|(known, _)| *known).collect();
            return Err(format!(
                "{name} is one of {}, not {value:?}",
                known.join(", ")
            ));
        };
        values.push(*parsed);
    }
    Ok(values)
}

/// The time `text` gives for `since` or `until` (`name`), in Unix milliseconds: a duration
/// before `now` (`7d`, `24h`, `30m`), a date (`2026-11-17`), a time (RFC 3339) or Unix
/// milliseconds. A date `until` takes is the end of that day (UTC), so the day is in; a date
/// `since` takes is its start. None when it is empty.
pub fn time_ms(name: &str, text: Option<&str>, now: DateTime<Utc>) -> Result<Option<u64>, String> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text
            .parse()
            .map(Some)
            .map_err(|_| format!("{name} {text:?} is too large a time"));
    }
    let mut at = crate::factory::metrics::parse_since(text, now)
        .map_err(|e| format!("{name}: {e:#}, or Unix milliseconds"))?;
    if name == "until" && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok() {
        at += chrono::Duration::days(1);
    }
    Ok(Some(u64::try_from(at.timestamp_millis()).unwrap_or(0)))
}

/// A page's size: `text` as a whole number from 1 to `most` (a larger one is `most`), else
/// `default`.
pub fn limit(text: Option<&str>, default: usize, most: usize) -> Result<usize, String> {
    match text.map(str::trim).filter(|text| !text.is_empty()) {
        None => Ok(default),
        Some(text) => match text.parse::<usize>() {
            Ok(0) | Err(_) => Err(format!(
                "limit is a whole number from 1 to {most}, not {text:?}"
            )),
            Ok(n) => Ok(n.min(most)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_lists_and_limits_are_read_as_the_lists_take_them_and_refused_with_why() {
        let now = DateTime::parse_from_rfc3339("2026-11-20T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ms = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .unwrap()
                .timestamp_millis() as u64
        };
        assert_eq!(time_ms("since", None, now), Ok(None));
        assert_eq!(time_ms("since", Some(" "), now), Ok(None));
        assert_eq!(
            time_ms("since", Some("1d"), now),
            Ok(Some(ms("2026-11-19T12:00:00Z")))
        );
        assert_eq!(
            time_ms("since", Some("2026-11-17"), now),
            Ok(Some(ms("2026-11-17T00:00:00Z")))
        );
        // A day until takes is in, whole.
        assert_eq!(
            time_ms("until", Some("2026-11-17"), now),
            Ok(Some(ms("2026-11-18T00:00:00Z")))
        );
        assert_eq!(
            time_ms("until", Some("2026-11-17T08:30:00Z"), now),
            Ok(Some(ms("2026-11-17T08:30:00Z")))
        );
        assert_eq!(time_ms("until", Some("1234"), now), Ok(Some(1234)));
        let refused = time_ms("since", Some("soon"), now).unwrap_err();
        assert!(refused.starts_with("since: "), "{refused}");

        let names = [("pass", 1), ("fail", 2)];
        assert_eq!(
            one_of("verdict", Some("pass, FAIL,"), &names),
            Ok(vec![1, 2])
        );
        assert_eq!(one_of("verdict", None, &names), Ok(vec![]));
        assert_eq!(
            one_of("verdict", Some("maybe"), &names),
            Err("verdict is one of pass, fail, not \"maybe\"".to_owned())
        );

        assert_eq!(limit(None, 20, 200), Ok(20));
        assert_eq!(limit(Some("5"), 20, 200), Ok(5));
        assert_eq!(limit(Some("5000"), 20, 200), Ok(200));
        assert!(limit(Some("0"), 20, 200).is_err());
        assert!(limit(Some("many"), 20, 200).is_err());

        assert_eq!(words(Some("  Fix  CI ")), ["fix", "ci"]);
        assert!(has_words("fix the ci job", &words(Some("CI fix"))));
        assert!(!has_words("fix the ci job", &words(Some("fix docs"))));
    }
}
