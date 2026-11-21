//! Semantic color tokens (decisions 14 and 39).
//!
//! Surfaces never name a color. They ask for a token (`status.blocked`,
//! `border.focus`, `accent`, `text.muted`, `bg.selected`) and the [`Theme`] answers.
//! The default theme uses only the terminal's 16 ANSI colors, so it follows whatever
//! palette Ghostty, Rex or wallust set. A [`Palette`] says what RGB those 16 colors
//! are, which is what the contrast lint ([`Theme::check`]) needs.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::kind::State;

/// The minimum contrast of `text.muted` on `bg.selected` (WCAG AA, decision 39).
pub const MIN_MUTED_CONTRAST: f64 = 4.5;

/// The minimum contrast of `bg.selected` against the terminal background. Below this
/// the selected row's fill is invisible and selection is shown by nothing but text.
/// A low bar on purpose: it catches a fill that equals (or nearly equals) the
/// background, such as ANSI 0 in most palettes, not a merely subtle one.
pub const MIN_SELECTED_FILL_CONTRAST: f64 = 1.2;

/// The config spellings of the 16 ANSI colors, by index.
pub const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright-black",
    "bright-red",
    "bright-green",
    "bright-yellow",
    "bright-blue",
    "bright-magenta",
    "bright-cyan",
    "bright-white",
];

/// An 8-bit-per-channel color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// WCAG 2.x relative luminance.
    pub fn luminance(self) -> f64 {
        fn channel(c: u8) -> f64 {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(self.0) + 0.7152 * channel(self.1) + 0.0722 * channel(self.2)
    }

    /// WCAG 2.x contrast ratio between two colors, from 1.0 to 21.0.
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn parse_hex(s: &str) -> Option<Self> {
        let hex = s.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self(byte(0)?, byte(2)?, byte(4)?))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// A color as a theme names it.
///
/// Spelled in YAML as `default` (the terminal's own foreground or background), one of
/// the 16 ANSI names (`black` ... `bright-white`), or a quoted `"#rrggbb"`. The quotes
/// matter: unquoted, YAML reads `#` as the start of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// The terminal's default foreground or background, depending on where it is used.
    Default,
    /// One of the 16 ANSI colors, by index (0 to 15).
    Ansi(u8),
    /// A literal RGB color.
    Rgb(Rgb),
}

/// Where a color is drawn: it decides what [`Color::Default`] resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Text and glyphs.
    Foreground,
    /// Fills.
    Background,
}

impl Color {
    /// The RGB this color has under `palette`.
    pub fn resolve(self, palette: &Palette, layer: Layer) -> Rgb {
        match self {
            Self::Default => match layer {
                Layer::Foreground => palette.foreground,
                Layer::Background => palette.background,
            },
            Self::Ansi(i) => palette.ansi[usize::from(i & 0x0f)],
            Self::Rgb(rgb) => rgb,
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Ansi(i) => f.write_str(ANSI_NAMES[usize::from(i & 0x0f)]),
            Self::Rgb(rgb) => rgb.fmt(f),
        }
    }
}

/// A color string that is not `default`, an ANSI name or `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid color `{0}`: expected `default`, an ANSI name such as `bright-black`, or \"#rrggbb\""
)]
pub struct ParseColorError(String);

impl FromStr for Color {
    type Err = ParseColorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "default" {
            return Ok(Self::Default);
        }
        if let Some(i) = ANSI_NAMES.iter().position(|n| *n == s) {
            // ANSI_NAMES has 16 entries, so the index always fits.
            return Ok(Self::Ansi(u8::try_from(i).unwrap_or(0)));
        }
        Rgb::parse_hex(s)
            .map(Self::Rgb)
            .ok_or_else(|| ParseColorError(s.to_owned()))
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Color {
    fn schema_name() -> Cow<'static, str> {
        "Color".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        let mut names = vec!["default"];
        names.extend(ANSI_NAMES);
        json_schema!({
            "description": "`default`, one of the 16 ANSI color names, or a quoted \"#rrggbb\".",
            "anyOf": [
                { "type": "string", "enum": names },
                { "type": "string", "pattern": "^#[0-9a-fA-F]{6}$" }
            ]
        })
    }
}

/// What RGB the terminal's 16 ANSI colors, foreground and background are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    /// ANSI colors 0 to 15.
    pub ansi: [Rgb; 16],
    /// The default foreground.
    pub foreground: Rgb,
    /// The default background.
    pub background: Rgb,
}

impl Palette {
    /// xterm's stock palette: the reference `tde theme --check` uses when it is given
    /// no palette, so a theme is linted against something real rather than nothing.
    pub const XTERM: Self = Self {
        ansi: [
            Rgb(0x00, 0x00, 0x00),
            Rgb(0xcd, 0x00, 0x00),
            Rgb(0x00, 0xcd, 0x00),
            Rgb(0xcd, 0xcd, 0x00),
            Rgb(0x00, 0x00, 0xee),
            Rgb(0xcd, 0x00, 0xcd),
            Rgb(0x00, 0xcd, 0xcd),
            Rgb(0xe5, 0xe5, 0xe5),
            Rgb(0x7f, 0x7f, 0x7f),
            Rgb(0xff, 0x00, 0x00),
            Rgb(0x00, 0xff, 0x00),
            Rgb(0xff, 0xff, 0x00),
            Rgb(0x5c, 0x5c, 0xff),
            Rgb(0xff, 0x00, 0xff),
            Rgb(0x00, 0xff, 0xff),
            Rgb(0xff, 0xff, 0xff),
        ],
        foreground: Rgb(0xe5, 0xe5, 0xe5),
        background: Rgb(0x00, 0x00, 0x00),
    };

    /// Read a wallust (or pywal) `colors.json`: `special.{foreground,background}` and
    /// `colors.color0` to `colors.color15`, each `"#rrggbb"`. Other keys are ignored,
    /// because wallust owns that file and adds to it.
    pub fn from_wallust_json(json: &str) -> Result<Self, WallustError> {
        let doc: serde_json::Value = serde_json::from_str(json).map_err(WallustError::Json)?;
        let get = |path: [&str; 2]| -> Result<Rgb, WallustError> {
            let key = path.join(".");
            let s = doc
                .get(path[0])
                .and_then(|v| v.get(path[1]))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| WallustError::Missing(key.clone()))?;
            Rgb::parse_hex(s).ok_or_else(|| WallustError::BadColor(key, s.to_owned()))
        };
        let mut ansi = [Rgb(0, 0, 0); 16];
        for (i, slot) in ansi.iter_mut().enumerate() {
            *slot = get(["colors", &format!("color{i}")])?;
        }
        Ok(Self {
            ansi,
            foreground: get(["special", "foreground"])?,
            background: get(["special", "background"])?,
        })
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::XTERM
    }
}

/// A wallust `colors.json` that tde cannot use.
#[derive(Debug, thiserror::Error)]
pub enum WallustError {
    /// Not JSON.
    #[error("not valid JSON: {0}")]
    Json(serde_json::Error),
    /// A required key is absent or not a string.
    #[error("missing string `{0}`")]
    Missing(String),
    /// A required key is not `#rrggbb`.
    #[error("`{0}` is `{1}`, expected \"#rrggbb\"")]
    BadColor(String, String),
}

/// The resolved theme: one color per semantic token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// `status.blocked`
    pub status_blocked: Color,
    /// `status.done`
    pub status_done: Color,
    /// `status.working`
    pub status_working: Color,
    /// `status.idle`
    pub status_idle: Color,
    /// `status.error`
    pub status_error: Color,
    /// `status.quiet`
    pub status_quiet: Color,
    /// `border.focus`: the focused pane's divider.
    pub border_focus: Color,
    /// `accent`
    pub accent: Color,
    /// `text.muted`
    pub text_muted: Color,
    /// `bg.selected`: the selected row.
    pub bg_selected: Color,
}

impl Default for Theme {
    /// The 16-ANSI-color default.
    ///
    /// `bg.selected` is blue, not black: ANSI 0 is the terminal background in most
    /// palettes, which would make the selected row's fill invisible. `text.muted` is
    /// white (ANSI 7), which most palettes set dimmer than the foreground, and reads
    /// 7.5:1 on the blue fill under xterm. `status.idle` follows the foreground so its
    /// glyph does not vanish into the fill. Status colors follow decision 50: blocked
    /// and error share red and differ by glyph, working is yellow, done is green.
    fn default() -> Self {
        Self {
            status_blocked: Color::Ansi(1),
            status_done: Color::Ansi(2),
            status_working: Color::Ansi(3),
            status_idle: Color::Default,
            status_error: Color::Ansi(1),
            status_quiet: Color::Ansi(8),
            border_focus: Color::Ansi(4),
            accent: Color::Ansi(5),
            text_muted: Color::Ansi(7),
            bg_selected: Color::Ansi(4),
        }
    }
}

/// One contrast-lint failure: `fg` drawn on `bg` is below `min`.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// The token in front.
    pub fg: &'static str,
    /// The token (or `terminal background`) behind it.
    pub bg: &'static str,
    /// The measured ratio.
    pub ratio: f64,
    /// The required ratio.
    pub min: f64,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} is {:.2}:1, needs at least {:.1}:1",
            self.fg, self.bg, self.ratio, self.min
        )
    }
}

impl Theme {
    /// The color for a state.
    pub const fn status(&self, state: State) -> Color {
        match state {
            State::Blocked => self.status_blocked,
            State::Done => self.status_done,
            State::Working => self.status_working,
            State::Idle => self.status_idle,
            State::Error => self.status_error,
            State::Quiet => self.status_quiet,
        }
    }

    /// Every token with its color, in display order.
    pub fn tokens(&self) -> [(&'static str, Color); 10] {
        [
            ("status.blocked", self.status_blocked),
            ("status.done", self.status_done),
            ("status.working", self.status_working),
            ("status.idle", self.status_idle),
            ("status.error", self.status_error),
            ("status.quiet", self.status_quiet),
            ("border.focus", self.border_focus),
            ("accent", self.accent),
            ("text.muted", self.text_muted),
            ("bg.selected", self.bg_selected),
        ]
    }

    /// The default theme with the config's overrides applied.
    pub fn from_config(config: &ThemeConfig) -> Self {
        let mut t = Self::default();
        let set = |slot: &mut Color, v: Option<Color>| {
            if let Some(c) = v {
                *slot = c;
            }
        };
        set(&mut t.status_blocked, config.status.blocked);
        set(&mut t.status_done, config.status.done);
        set(&mut t.status_working, config.status.working);
        set(&mut t.status_idle, config.status.idle);
        set(&mut t.status_error, config.status.error);
        set(&mut t.status_quiet, config.status.quiet);
        set(&mut t.border_focus, config.border.focus);
        set(&mut t.accent, config.accent);
        set(&mut t.text_muted, config.text.muted);
        set(&mut t.bg_selected, config.bg.selected);
        t
    }

    /// Lint the theme under `palette`. Empty means it passes.
    ///
    /// - `text.muted` on `bg.selected` reaches [`MIN_MUTED_CONTRAST`] (decision 39).
    /// - `bg.selected` stands out from the terminal background by
    ///   [`MIN_SELECTED_FILL_CONTRAST`], so the selected row is visible.
    pub fn check(&self, palette: &Palette) -> Vec<Finding> {
        let muted = self.text_muted.resolve(palette, Layer::Foreground);
        let selected = self.bg_selected.resolve(palette, Layer::Background);
        let rules = [
            (
                "text.muted",
                "bg.selected",
                muted.contrast(selected),
                MIN_MUTED_CONTRAST,
            ),
            (
                "bg.selected",
                "terminal background",
                selected.contrast(palette.background),
                MIN_SELECTED_FILL_CONTRAST,
            ),
        ];
        rules
            .into_iter()
            .filter(|&(_, _, ratio, min)| ratio < min)
            .map(|(fg, bg, ratio, min)| Finding { fg, bg, ratio, min })
            .collect()
    }
}

/// The `theme:` section of the config. Every token is optional and overrides the
/// default theme.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// A wallust `colors.json` to resolve ANSI colors with (for `tde theme --check`).
    /// `~` is the home directory; a relative path is relative to this config file's
    /// directory. Read only, never written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    /// `status.*` tokens.
    pub status: StatusColors,
    /// `border.*` tokens.
    pub border: BorderColors,
    /// `accent`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Color>,
    /// `text.*` tokens.
    pub text: TextColors,
    /// `bg.*` tokens.
    pub bg: BgColors,
}

impl ThemeConfig {
    /// `palette` as a path: `~` expanded, relative paths taken from the directory of
    /// the config file at `config_path`.
    pub fn palette_path(&self, config_path: &std::path::Path) -> Option<std::path::PathBuf> {
        self.palette
            .as_deref()
            .map(|raw| crate::config::resolve_config_path(raw, config_path))
    }
}

/// `theme.status`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct StatusColors {
    /// Waiting on the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<Color>,
    /// Finished, result not seen yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<Color>,
    /// Running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working: Option<Color>,
    /// Waiting for input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<Color>,
    /// Failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Color>,
    /// Quiet or cached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiet: Option<Color>,
}

/// `theme.border`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BorderColors {
    /// The focused pane's divider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Color>,
}

/// `theme.text`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TextColors {
    /// Secondary text. Must reach 4.5:1 on `bg.selected`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<Color>,
}

/// `theme.bg`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BgColors {
    /// The selected row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Color>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_uses_only_terminal_colors() {
        for (token, color) in Theme::default().tokens() {
            assert!(
                matches!(color, Color::Default | Color::Ansi(0..16)),
                "{token} is {color}"
            );
        }
    }

    #[test]
    fn default_selected_fill_is_not_the_terminal_background() {
        let theme = Theme::default();
        assert_ne!(theme.bg_selected, Color::Default);
        assert_ne!(theme.bg_selected, Color::Ansi(0));
        let fill = theme
            .bg_selected
            .resolve(&Palette::XTERM, Layer::Background);
        assert_ne!(fill, Palette::XTERM.background);
    }

    #[test]
    fn selected_fill_equal_to_background_fails_check() {
        for bg_selected in [Color::Ansi(0), Color::Default] {
            let theme = Theme {
                bg_selected,
                text_muted: Color::Ansi(15),
                ..Theme::default()
            };
            let findings = theme.check(&Palette::XTERM);
            assert_eq!(findings.len(), 1, "{bg_selected}: {findings:?}");
            assert_eq!(
                (findings[0].fg, findings[0].bg),
                ("bg.selected", "terminal background")
            );
            assert!((findings[0].ratio - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn default_theme_passes_check_under_xterm() {
        assert_eq!(Theme::default().check(&Palette::XTERM), vec![]);
    }

    #[test]
    fn low_contrast_muted_text_fails_check() {
        let theme = Theme {
            text_muted: Color::Ansi(8),
            bg_selected: Color::Ansi(7),
            ..Theme::default()
        };
        let findings = theme.check(&Palette::XTERM);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].fg, "text.muted");
        assert!(findings[0].ratio < MIN_MUTED_CONTRAST);
    }

    #[test]
    fn contrast_matches_wcag_reference_values() {
        let black = Rgb(0, 0, 0);
        let white = Rgb(255, 255, 255);
        assert!((black.contrast(white) - 21.0).abs() < 1e-9);
        assert!((white.contrast(white) - 1.0).abs() < 1e-9);
        // #767676 on white is the classic 4.54:1 AA boundary.
        let ratio = Rgb(0x76, 0x76, 0x76).contrast(white);
        assert!((ratio - 4.54).abs() < 0.01, "{ratio}");
    }

    #[test]
    fn colors_round_trip_through_strings() {
        for s in ["default", "black", "bright-white", "#0a0B0c"] {
            let c: Color = s.parse().expect("valid color");
            assert_eq!(c.to_string(), s.to_ascii_lowercase());
        }
        assert!("#12345".parse::<Color>().is_err());
        assert!("grey".parse::<Color>().is_err());
    }

    #[test]
    fn wallust_colors_json_imports() {
        let mut colors = String::new();
        for i in 0..16 {
            colors.push_str(&format!("\"color{i}\": \"#{i:02x}{i:02x}{i:02x}\","));
        }
        colors.pop();
        let json = format!(
            r##"{{"wallpaper": "/path/to/wall.png", "alpha": "100",
                "special": {{"background": "#101010", "foreground": "#f0f0f0", "cursor": "#ffffff"}},
                "colors": {{{colors}}}}}"##
        );
        let p = Palette::from_wallust_json(&json).expect("parses");
        assert_eq!(p.background, Rgb(0x10, 0x10, 0x10));
        assert_eq!(p.foreground, Rgb(0xf0, 0xf0, 0xf0));
        assert_eq!(p.ansi[15], Rgb(0x0f, 0x0f, 0x0f));
        assert_eq!(Color::Ansi(15).resolve(&p, Layer::Foreground), p.ansi[15]);
        assert_eq!(Color::Default.resolve(&p, Layer::Background), p.background);
    }

    #[test]
    fn wallust_missing_color_is_an_error() {
        let err = Palette::from_wallust_json(r##"{"special": {}, "colors": {}}"##)
            .expect_err("incomplete");
        assert!(err.to_string().contains("colors.color0"), "{err}");
    }

    #[test]
    fn overrides_replace_only_what_they_name() {
        let config = ThemeConfig {
            accent: Some(Color::Rgb(Rgb(1, 2, 3))),
            ..ThemeConfig::default()
        };
        let theme = Theme::from_config(&config);
        assert_eq!(theme.accent, Color::Rgb(Rgb(1, 2, 3)));
        assert_eq!(theme.text_muted, Theme::default().text_muted);
    }
}
