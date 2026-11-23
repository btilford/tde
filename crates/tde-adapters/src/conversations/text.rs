//! Text and time helpers shared by the conversation sources.

use serde_json::Value;

/// The longest preview message kept, in characters.
pub(crate) const PREVIEW_CHARS: usize = 280;

/// The longest name shown, in characters.
pub(crate) const NAME_CHARS: usize = 80;

/// `s` on one line, whitespace runs collapsed to one space, cut to `max`
/// characters with an ellipsis.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        return joined;
    }
    let mut out: String = joined.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// The text of a message `content`: a string, or the `text` of each text block of
/// an array, joined. Tool calls, tool results and images have no text.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A string field, if present and not empty.
pub(crate) fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// An RFC 3339 / ISO 8601 UTC time (`2026-11-20T10:00:00.123Z`, or with a
/// `+01:00` offset) as seconds since the Unix epoch.
pub(crate) fn iso_seconds(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse().ok() };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        rest = &frac[digits..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hm = rest[1..].replace(':', "");
            if hm.len() != 4 {
                return None;
            }
            let oh: i64 = hm[..2].parse().ok()?;
            let om: i64 = hm[2..].parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_collapses_and_cuts() {
        assert_eq!(one_line("  a\n\n b\tc  ", 80), "a b c");
        assert_eq!(one_line("hello world again", 11), "hello worl…");
        assert_eq!(one_line("abcdefgh", 4), "abc…");
        assert_eq!(one_line("", 4), "");
    }

    #[test]
    fn content_text_takes_text_blocks_only() {
        let v: Value = serde_json::json!([
            {"type": "text", "text": "one"},
            {"type": "tool_use", "name": "x"},
            {"type": "text", "text": "two"}
        ]);
        assert_eq!(content_text(&v), "one\ntwo");
        assert_eq!(content_text(&Value::String("s".into())), "s");
        assert_eq!(
            content_text(&serde_json::json!([{"type": "tool_result"}])),
            ""
        );
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_seconds("2026-11-20T10:00:00.123Z"), Some(1_795_168_800));
        assert_eq!(
            iso_seconds("2026-11-20T11:00:00+01:00"),
            Some(1_795_168_800)
        );
        assert_eq!(iso_seconds("2000-02-29T00:00:00Z"), Some(951_782_400));
        assert_eq!(iso_seconds("yesterday"), None);
        assert_eq!(iso_seconds("2026-13-01T00:00:00Z"), None);
    }
}
