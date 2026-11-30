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

/// How `s` ends, when [`one_line`] at `head` characters does not keep all of it:
/// its last `max` characters on one line, never any [`one_line`] already keeps.
/// Cut from a longer message, it starts at a sentence where one starts in the
/// first half of them, else at a word, so it never opens on a fragment. `None` when the head is
/// the whole of `s`. Cuts on `char` boundaries only.
pub(crate) fn tail_line(s: &str, head: usize, max: usize) -> Option<String> {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() <= head || max == 0 {
        return None;
    }
    // The head keeps `head - 1` characters before its ellipsis.
    let kept = head.saturating_sub(1);
    let window = chars.len().saturating_sub(max);
    let from = window.max(kept);
    // A sentence starts after `.`, `!` or `?` and a space, or right after a
    // full-width `。`, `！` or `？`.
    let starts_sentence = |i: usize| match i.checked_sub(1).map(|p| chars[p]) {
        Some('。' | '！' | '？') => true,
        Some(' ') => i >= 2 && matches!(chars[i - 2], '.' | '!' | '?'),
        _ => false,
    };
    let next_word = |from: usize| {
        chars[from..]
            .iter()
            .position(|&c| c == ' ')
            .map_or(from, |i| from + i + 1)
    };
    let from = if window > kept && !starts_sentence(from) {
        // Cut from the window: the next sentence in its first half (a later one
        // would drop most of the ending), else the next word.
        let half = from + (chars.len() - from) / 2;
        (from + 1..=half)
            .find(|&i| starts_sentence(i))
            .unwrap_or_else(|| {
                if chars[from - 1] == ' ' {
                    from
                } else {
                    next_word(from)
                }
            })
    } else if from > 0 && chars[from - 1] != ' ' {
        // Mid-word: start at the next word, if one starts before the end.
        next_word(from)
    } else {
        from
    };
    let tail: String = chars[from..].iter().collect();
    let tail = tail.trim();
    (!tail.is_empty()).then(|| tail.to_owned())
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
    fn tail_line_keeps_the_ending_and_nothing_the_head_keeps() {
        assert_eq!(tail_line("short", 10, 10), None, "the head is all of it");
        assert_eq!(tail_line("exactly10!", 10, 10), None);
        // The head of "one two three four five six" at 10 is "one two…".
        assert_eq!(
            tail_line("one two three four five six", 10, 9).as_deref(),
            Some("five six"),
            "starts at a word"
        );
        assert_eq!(
            tail_line("one two three four", 10, 50).as_deref(),
            Some("four"),
            "never before the head's cut, whole words"
        );
        assert_eq!(
            tail_line("a\n\nb   c d e f g h i j k l", 6, 4).as_deref(),
            Some("k l")
        );
        // One long word: cut on a char boundary, not a word.
        assert_eq!(tail_line("abcdefghij", 4, 3).as_deref(), Some("hij"));
    }

    #[test]
    fn tail_line_cut_from_a_long_message_starts_at_a_sentence() {
        let s = "Intro words here and more. The work went a long way. Outcome: all 42 pass.";
        // The window opens inside "way.": the tail starts at the next sentence.
        assert_eq!(
            tail_line(s, 5, 26).as_deref(),
            Some("Outcome: all 42 pass."),
            "never opens on a fragment like \"way. Outcome\""
        );
        // Already at a sentence: kept as it is.
        assert_eq!(
            tail_line(s, 5, 21).as_deref(),
            Some("Outcome: all 42 pass.")
        );
        // No sentence starts in the window's first half: the next word.
        assert_eq!(tail_line(s, 5, 12).as_deref(), Some("all 42 pass."));
        // `?` and `!` end sentences too.
        assert_eq!(
            tail_line("Long setup text first. Done! Ship it now?", 5, 20).as_deref(),
            Some("Done! Ship it now?")
        );
        assert_eq!(
            tail_line("Long setup text first. Done! Ship it now?", 5, 14).as_deref(),
            Some("Ship it now?")
        );
        // Full-width ends: the sentence after `。`, on char boundaries.
        let cjk = "日本語の回答はここに長く続きます。結論は最後にあります。以上です";
        assert_eq!(tail_line(cjk, 8, 6).as_deref(), Some("以上です"));
        // A sentence late in the window would drop most of it: the window's start.
        assert_eq!(
            tail_line(cjk, 8, 12).as_deref(),
            Some("最後にあります。以上です")
        );
        for max in 1..40 {
            if let Some(t) = tail_line(cjk, 8, max) {
                assert!(cjk.ends_with(&t), "{max}: {t}");
            }
        }
    }

    #[test]
    fn tail_line_cuts_multibyte_text_on_char_boundaries() {
        let cjk = "日本語の回答はここに長く続きます。結論は最後にあります";
        let t = tail_line(cjk, 8, 6).expect("a tail");
        assert_eq!(t, "は最後にあります".chars().skip(2).collect::<String>());
        let emoji = "🎉 party 🎉🎉 done 🎉🎉🎉 ok?";
        for max in 1..20 {
            if let Some(t) = tail_line(emoji, 5, max) {
                assert!(emoji.ends_with(&t), "{max}: {t}");
            }
        }
        // Head and tail together never repeat a character.
        let s = "αβγ δεζ ηθι κλμ";
        let head = one_line(s, 9);
        let tail = tail_line(s, 9, 100).expect("a tail");
        assert_eq!(head, "αβγ δεζ…");
        assert_eq!(tail, "ηθι κλμ");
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
