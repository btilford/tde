//! The `status:` section of the config: how long a working agent may stay silent.

use std::borrow::Cow;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `status:` in the config file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct StatusConfig {
    /// How long an agent that is working may say nothing (no output, no tool event)
    /// before it shows as silent, in a dimmed yellow (an unknown, not a warning: it
    /// counts as neither needing you nor wanting a look). A number and a unit: `90s`,
    /// `20m` (the default), `1h`, `1h30m`. Also accepted as `stalled_after`, its old
    /// name.
    #[serde(alias = "stalled_after")]
    pub silent_after: SilentAfter,
}

/// A silence, in whole seconds. Written as text: `20m`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilentAfter(i64);

impl SilentAfter {
    /// The default, 20 minutes.
    pub const DEFAULT: Self = Self(20 * 60);

    /// A silence of `secs` seconds. Never zero: that would silence every working agent.
    pub const fn from_secs(secs: i64) -> Option<Self> {
        if secs > 0 { Some(Self(secs)) } else { None }
    }

    /// The silence in seconds.
    pub const fn secs(self) -> i64 {
        self.0
    }
}

impl Default for SilentAfter {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl std::fmt::Display for SilentAfter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (h, m, s) = (self.0 / 3600, self.0 % 3600 / 60, self.0 % 60);
        if h > 0 {
            write!(f, "{h}h")?;
        }
        if m > 0 {
            write!(f, "{m}m")?;
        }
        if s > 0 {
            write!(f, "{s}s")?;
        }
        Ok(())
    }
}

impl FromStr for SilentAfter {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || {
            format!(
                "status.silent_after: {text:?} is not a duration: write a number and a unit, \
                 such as 90s, 20m or 1h30m"
            )
        };
        let mut total: i64 = 0;
        let mut number = String::new();
        let mut any = false;
        // Hours, then minutes, then seconds, each at most once: what the schema says.
        let mut last_unit = i64::MAX;
        for c in text.trim().chars() {
            if c.is_ascii_digit() {
                number.push(c);
                continue;
            }
            let unit = match c {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return Err(bad()),
            };
            if unit >= last_unit {
                return Err(bad());
            }
            last_unit = unit;
            let n: i64 = number.parse().map_err(|_| bad())?;
            total = n
                .checked_mul(unit)
                .and_then(|v| total.checked_add(v))
                .ok_or_else(bad)?;
            number.clear();
            any = true;
        }
        if !number.is_empty() || !any {
            return Err(bad());
        }
        Self::from_secs(total).ok_or_else(|| {
            "status.silent_after: must be longer than zero, or every working agent is silent"
                .to_owned()
        })
    }
}

impl Serialize for SilentAfter {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SilentAfter {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for SilentAfter {
    fn schema_name() -> Cow<'static, str> {
        "SilentAfter".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A duration of whole hours, minutes and seconds, largest unit first: 90s, 20m, 1h30m.",
            "type": "string",
            "pattern": "^([0-9]+h([0-9]+m)?([0-9]+s)?|[0-9]+m([0-9]+s)?|[0-9]+s)$",
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_old_stalled_after_key_still_loads() {
        let new: StatusConfig = serde_saphyr::from_str("silent_after: 30m\n").expect("new");
        let old: StatusConfig = serde_saphyr::from_str("stalled_after: 30m\n").expect("old");
        assert_eq!(old, new);
        assert_eq!(old.silent_after.secs(), 30 * 60);
    }

    use super::*;

    #[test]
    fn durations_parse_and_print_back() {
        for (text, secs) in [("20m", 1200), ("45s", 45), ("1h", 3600), ("1h30m", 5400)] {
            let d: SilentAfter = text.parse().expect(text);
            assert_eq!(d.secs(), secs);
            assert_eq!(d.to_string(), text);
        }
        assert_eq!(SilentAfter::default().to_string(), "20m");
        assert_eq!(
            "90s".parse::<SilentAfter>().expect("90s").to_string(),
            "1m30s"
        );
    }

    #[test]
    fn the_schema_pattern_and_the_parser_agree() {
        let schema = serde_json::Value::from(SilentAfter::json_schema(
            &mut schemars::SchemaGenerator::default(),
        ));
        let re = regex::Regex::new(schema["pattern"].as_str().expect("pattern")).expect("regex");
        for text in [
            "20m", "1h", "45s", "1h30m", "1h30m15s", "2m5s", "1h5s", "", "30s1h", "5m5m", "m",
            "20", "1d", "1h 5m", "-5m",
        ] {
            assert_eq!(
                re.is_match(text),
                text.parse::<SilentAfter>().is_ok(),
                "{text:?}"
            );
        }
        // The one thing the pattern cannot say: zero is refused by the parser.
        assert!(re.is_match("0m") && "0m".parse::<SilentAfter>().is_err());
    }

    #[test]
    fn a_bad_duration_names_the_key() {
        for text in [
            "",
            "20",
            "m",
            "0m",
            "-5m",
            "20 minutes",
            "1d",
            "30s1h",
            "5m5m",
            "1h1h",
        ] {
            let e = text.parse::<SilentAfter>().expect_err(text);
            assert!(e.starts_with("status.silent_after:"), "{e}");
        }
    }
}
