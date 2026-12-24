//! Semantic color tokens (decisions 14 and 39).
//!
//! Surfaces never name a color. They ask for a token (`status.blocked`,
//! `border.focus`, `accent`, `text.muted`, `bg.selected`) and the [`Theme`] answers.
//! The default theme is the terminal's ANSI colors plus three slots of the 256-color
//! palette (silent 136, warn 208, muted 247), so it follows whatever palette Ghostty,
//! Rex or wallust set. A [`Palette`] says what RGB the 16 ANSI colors are, which is
//! what the contrast lint ([`Theme::check`]) needs.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::kind::State;

/// The minimum contrast of `text.muted` on `bg.selected` (WCAG AA, decision 39).
pub const MIN_MUTED_CONTRAST: f64 = 4.5;

/// The default `text.muted`: grey slot 247 of the 256-color palette, `#9e9e9e`. It is
/// 6.1:1 on Catppuccin Mocha's background (`#1e1e2e`, the screenshots' theme) and 7.8:1
/// on xterm's black, so muted text meets [`MIN_MUTED_CONTRAST`] on dark palettes. On a
/// white background it is 2.7:1: `tde theme --check` warns there, and a light palette
/// wants `text.muted: color240` (7.1:1 on white).
pub const DEFAULT_MUTED: Color = Color::Indexed(247);

/// The default `text.body` on a dark background: 256-color slot 252, `#d0d0d0`, a
/// near-white. 11:1 on Catppuccin Mocha's background and 13.6:1 on xterm's black.
/// An explicit color, never the terminal's default foreground: tmux's inactive
/// `window-style` remaps only the default, so text drawn in a slot stays as it is
/// when the pane loses focus.
pub const DARK_TEXT: Color = Color::Indexed(252);

/// The default `text.body` on a light background: 256-color slot 235, `#262626`.
/// 15:1 on white.
pub const LIGHT_TEXT: Color = Color::Indexed(235);

/// The default `text.muted` on a light background: 256-color slot 240, `#585858`,
/// 7:1 on white. [`DEFAULT_MUTED`] is 2.7:1 there.
pub const LIGHT_MUTED: Color = Color::Indexed(240);

/// The default `status.silent`: 256-color slot 136, a dimmed yellow. Working is ANSI
/// yellow; a silent agent is working that tde cannot see, so it is the same hue,
/// darker. The glyph and the word tell them apart.
pub const DEFAULT_SILENT: Color = Color::Indexed(136);

/// The default `status.warn`: 256-color slot 208, orange. The tone of a real warning
/// (a quota getting close, a refused key), which must not read as calm: it is not
/// the silent state's dim yellow.
pub const DEFAULT_WARN: Color = Color::Indexed(208);

/// The minimum contrast of `bg.selected` against the terminal background. Below this
/// the selected row's fill is invisible and selection is shown by nothing but text.
/// A low bar on purpose: it catches a fill that equals (or nearly equals) the
/// background, such as ANSI 0 in most palettes, not a merely subtle one.
pub const MIN_SELECTED_FILL_CONTRAST: f64 = 1.2;

/// The minimum contrast of a `dim` token on the terminal background (decision 39,
/// amended): 3:1, the WCAG floor for large text and UI parts. Dim halves the
/// foreground's contrast by definition, so it is below [`MIN_MUTED_CONTRAST`]. On
/// `bg.selected` a dim token is drawn at full foreground instead (see
/// [`Theme::check`]), so it is held to [`MIN_MUTED_CONTRAST`] there.
pub const MIN_DIM_CONTRAST: f64 = 3.0;

/// Two tokens that must differ but resolve to colors closer than this draw a warning.
/// The distance is OKLab ΔE × 100, a perceptual one: black to white is 100, and about
/// 10 is where two colors stop reading as separate at a glance.
pub const SIMILAR_DELTA_E: f64 = 10.0;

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

/// A kind of color-vision deficiency `tde theme --check` simulates. Tritan is rare
/// and left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vision {
    /// No red cones: reds darken and blur into greens.
    Protan,
    /// No green cones: greens and reds blur together.
    Deutan,
}

impl Vision {
    /// Both, in the order the lint reports them.
    pub const ALL: [Self; 2] = [Self::Protan, Self::Deutan];

    /// The name the lint prints.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Protan => "protan",
            Self::Deutan => "deutan",
        }
    }

    /// Machado 2009, severity 1.0, for linear RGB.
    const fn matrix(self) -> [[f64; 3]; 3] {
        match self {
            Self::Protan => [
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ],
            Self::Deutan => [
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ],
        }
    }
}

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

    /// This color `t` of the way to `other` (0 is this one, 1 is `other`), channel
    /// by channel in sRGB: what a glyph easing into its fill is drawn in.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let step = |a: u8, b: u8| {
            let v = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
            // In 0..=255 by construction, so the cast cannot truncate.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = v.round() as u8;
            v
        };
        Self(
            step(self.0, other.0),
            step(self.1, other.1),
            step(self.2, other.2),
        )
    }

    /// The midpoint of two colors: how a terminal's dim attribute is modelled, the
    /// foreground blended halfway to the background it is drawn on.
    pub fn blend_half(self, other: Self) -> Self {
        let mid = |a: u8, b: u8| u8::try_from((u16::from(a) + u16::from(b)) / 2).unwrap_or(a);
        Self(
            mid(self.0, other.0),
            mid(self.1, other.1),
            mid(self.2, other.2),
        )
    }

    /// The xterm-256 slot (16 to 255: the 6x6x6 cube and the grey ramp) nearest this
    /// color in RGB. The 16 ANSI slots are never chosen: the terminal's palette
    /// decides their RGB, so they are no match for a color given as RGB.
    pub fn nearest_256(self) -> u8 {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let level = |v: u8| {
            (0u8..6)
                .min_by_key(|i| LEVELS[usize::from(*i)].abs_diff(v))
                .unwrap_or(0)
        };
        let cube = 16 + 36 * level(self.0) + 6 * level(self.1) + level(self.2);
        let avg = u8::try_from((u16::from(self.0) + u16::from(self.1) + u16::from(self.2)) / 3)
            .unwrap_or(u8::MAX);
        let step = (0u8..24)
            .min_by_key(|k| (8 + 10 * u16::from(*k)).abs_diff(u16::from(avg)))
            .unwrap_or(0);
        let grey = 232 + step;
        let want = |i: u8| xterm_256(i, &Palette::XTERM);
        if want(grey).distance(self) < want(cube).distance(self) {
            grey
        } else {
            cube
        }
    }

    /// The 256-color slot this color becomes ([`Rgb::nearest_256`]) and the RGB that
    /// slot is: the xterm cube and gray ramp are fixed, so it needs no palette.
    pub fn quantized(self) -> (u8, Self) {
        let slot = self.nearest_256();
        (slot, xterm_256(slot, &Palette::XTERM))
    }

    /// Perceptual distance: Euclidean distance in OKLab, times 100 (black to white
    /// is 100). Unlike RGB distance it does not call a pair of greens far apart and a
    /// pair of blues near.
    pub fn delta_e(self, other: Self) -> f64 {
        let (a, b) = (self.oklab(), other.oklab());
        100.0 * ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    fn linear(self) -> [f64; 3] {
        let ch = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        [ch(self.0), ch(self.1), ch(self.2)]
    }

    fn from_linear(l: [f64; 3]) -> Self {
        let ch = |c: f64| {
            let c = c.clamp(0.0, 1.0);
            let c = if c <= 0.003_130_8 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            // In 0 to 255 after the clamp: the cast cannot truncate or wrap.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = (c * 255.0).round() as u8;
            v
        };
        Self(ch(l[0]), ch(l[1]), ch(l[2]))
    }

    /// OKLab (Ottosson, 2020): lightness, then green-red and blue-yellow.
    fn oklab(self) -> [f64; 3] {
        let [r, g, b] = self.linear();
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        [
            0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
            1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
            0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
        ]
    }

    /// How a viewer with `vision` sees this color (Machado, Oliveira and Fernandes,
    /// 2009, severity 1.0, applied in linear RGB).
    #[must_use]
    pub fn simulate(self, vision: Vision) -> Self {
        let m = vision.matrix();
        let c = self.linear();
        let row = |r: [f64; 3]| r[0] * c[0] + r[1] * c[1] + r[2] * c[2];
        Self::from_linear([row(m[0]), row(m[1]), row(m[2])])
    }

    /// Euclidean distance in RGB.
    pub fn distance(self, other: Self) -> f64 {
        let d = |a: u8, b: u8| (f64::from(a) - f64::from(b)).powi(2);
        (d(self.0, other.0) + d(self.1, other.1) + d(self.2, other.2)).sqrt()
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
/// Spelled in YAML as `default` (the terminal's own foreground or background), `dim`
/// (the default foreground with the dim attribute), one of the 16 ANSI names
/// (`black` ... `bright-white`), `color0` to `color255` (a slot of the 256-color
/// palette; `color0` to `color15` are the ANSI colors), or a quoted `"#rrggbb"`. The
/// quotes matter: unquoted, YAML reads `#` as the start of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// The terminal's default foreground or background, depending on where it is used.
    Default,
    /// The terminal's default foreground drawn dim (SGR 2). It needs no palette slot,
    /// so it stays readable on a palette that shifts ANSI 7 and 8. As a background it
    /// is the default background.
    Dim,
    /// One of the 16 ANSI colors, by index (0 to 15). A larger index is a config error
    /// ([`ThemeConfig::validate`]), never masked down to one of the 16.
    Ansi(u8),
    /// A slot of the 256-color palette (16 to 255; 0 to 15 are [`Color::Ansi`]). The
    /// terminal decides the RGB of 0 to 15 only: 16 to 255 are the fixed xterm cube
    /// and gray ramp, so the contrast lint can resolve them without a palette.
    Indexed(u8),
    /// For `bg.selected`: reverse video. The fill is the terminal's default
    /// foreground and the text on it its default background, so the selected row
    /// reads in any palette without knowing a single RGB value. As a foreground it is
    /// the terminal's background.
    Inverse,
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
    /// Whether this color is drawn with the dim attribute.
    pub const fn is_dim(self) -> bool {
        matches!(self, Self::Dim)
    }

    /// The RGB this color has under `palette`. `dim` is an estimate: the foreground
    /// blended halfway to the terminal background (terminals render dim differently).
    pub fn resolve(self, palette: &Palette, layer: Layer) -> Rgb {
        self.resolve_on(palette, layer, palette.background)
    }

    /// As [`Self::resolve`], with `dim` blended toward `behind`, the color it is
    /// actually drawn on.
    pub fn resolve_on(self, palette: &Palette, layer: Layer, behind: Rgb) -> Rgb {
        match self {
            Self::Dim => match layer {
                Layer::Foreground => palette.foreground.blend_half(behind),
                Layer::Background => palette.background,
            },
            Self::Default => match layer {
                Layer::Foreground => palette.foreground,
                Layer::Background => palette.background,
            },
            Self::Ansi(i) | Self::Indexed(i) => xterm_256(i, palette),
            Self::Rgb(rgb) => rgb,
            Self::Inverse => match layer {
                Layer::Foreground => palette.background,
                Layer::Background => palette.foreground,
            },
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::Dim => f.write_str("dim"),
            Self::Ansi(i) => match ANSI_NAMES.get(usize::from(*i)) {
                Some(name) => f.write_str(name),
                None => write!(f, "color{i}"),
            },
            Self::Indexed(i) => write!(f, "color{i}"),
            Self::Rgb(rgb) => rgb.fmt(f),
            Self::Inverse => f.write_str("inverse"),
        }
    }
}

/// A color string that is not `default`, an ANSI name or `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid color `{0}`: expected `default`, `dim`, `inverse`, an ANSI name such as `bright-black`, `color0` to `color255`, or \"#rrggbb\""
)]
pub struct ParseColorError(String);

impl FromStr for Color {
    type Err = ParseColorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "default" {
            return Ok(Self::Default);
        }
        if s == "dim" {
            return Ok(Self::Dim);
        }
        if s == "inverse" {
            return Ok(Self::Inverse);
        }
        if let Some(i) = ANSI_NAMES.iter().position(|n| *n == s) {
            // ANSI_NAMES has 16 entries, so the index always fits.
            return Ok(Self::Ansi(u8::try_from(i).unwrap_or(0)));
        }
        if let Some(n) = s.strip_prefix("color")
            && !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit())
        {
            return match n.parse::<u8>() {
                Ok(i) if i < 16 => Ok(Self::Ansi(i)),
                Ok(i) => Ok(Self::Indexed(i)),
                Err(_) => Err(ParseColorError(s.to_owned())),
            };
        }
        Rgb::parse_hex(s)
            .map(Self::Rgb)
            .ok_or_else(|| ParseColorError(s.to_owned()))
    }
}

/// The RGB of slot `i` of the 256-color palette: 0 to 15 are the terminal's ANSI
/// colors (`palette`), 16 to 231 the 6x6x6 cube, 232 to 255 the gray ramp. A slot above
/// 15 is the same on every terminal, which is what lets the lint resolve it.
fn xterm_256(i: u8, palette: &Palette) -> Rgb {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match i {
        0..=15 => palette.ansi[usize::from(i)],
        16..=231 => {
            let n = usize::from(i - 16);
            Rgb(LEVELS[n / 36], LEVELS[n / 6 % 6], LEVELS[n % 6])
        }
        _ => {
            let v = 8 + 10 * (i - 232);
            Rgb(v, v, v)
        }
    }
}

/// How many colors the terminal draws. 256 is the floor: tde does not draw for fewer.
/// Truecolor is optional, used when it is detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ColorDepth {
    /// The 256-color palette.
    Indexed256,
    /// 24-bit color.
    TrueColor,
}

impl ColorDepth {
    /// What the terminal draws, from `COLORTERM` read through `var`. There is no
    /// terminal query: this is a heuristic.
    ///
    /// - `COLORTERM=truecolor` or `24bit`: [`Self::TrueColor`].
    /// - Anything else, whatever `TERM` says (a bare `xterm`, `screen` or `tmux`, or
    ///   none): [`Self::Indexed256`], the floor.
    pub fn detect(var: impl Fn(&str) -> Option<String>) -> Self {
        let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        if colorterm == "truecolor" || colorterm == "24bit" {
            Self::TrueColor
        } else {
            Self::Indexed256
        }
    }

    /// [`Self::detect`] on this process's environment.
    pub fn from_env() -> Self {
        Self::detect(|k| std::env::var(k).ok())
    }

    /// Whether `features` (tmux's `#{client_termfeatures}`, a comma-separated list)
    /// names `RGB`: the client terminal draws 24-bit color.
    pub fn from_tmux_features(features: &str) -> Self {
        if features.split(',').any(|f| f.trim() == "RGB") {
            Self::TrueColor
        } else {
            Self::Indexed256
        }
    }

    /// Whether `term` is a bare `screen` or `tmux`: no `-256color`, so a terminal
    /// that cannot say it draws 256 colors. tde runs at 256 colors anyway; the caller
    /// warns.
    pub fn is_bare_multiplexer_term(term: &str) -> bool {
        matches!(term, "screen" | "tmux")
    }
}

/// Whether the terminal's background is dark or light: it decides tde's default
/// `text.body` and `text.muted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Background {
    /// A dark background: near-white text ([`DARK_TEXT`]).
    Dark,
    /// A light background: near-black text ([`LIGHT_TEXT`]), a darker muted grey
    /// ([`LIGHT_MUTED`]).
    Light,
}

impl Background {
    /// The background `COLORFGBG` names (`"15;0"`: foreground 15 on background 0),
    /// as rxvt, Konsole and iTerm2 set it: the last field is the background's ANSI
    /// index. 7 and 9 to 15 are light, the rest dark. `None` when it is unset or
    /// does not read as a number.
    pub fn from_colorfgbg(value: &str) -> Option<Self> {
        let bg: u8 = value.rsplit(';').next()?.trim().parse().ok()?;
        Some(if bg == 7 || (9..=15).contains(&bg) {
            Self::Light
        } else {
            Self::Dark
        })
    }

    /// The background a palette's own background color is: light when its relative
    /// luminance is above the middle grey's, else dark. What `tde theme --check`
    /// lints against when `theme.background` is `auto`.
    pub fn of(background: Rgb) -> Self {
        if background.luminance() > 0.18 {
            Self::Light
        } else {
            Self::Dark
        }
    }
}

/// Where [`BackgroundSetting::resolve_why`] found the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundSource {
    /// `theme.background` names it.
    Setting,
    /// `COLORFGBG` says it.
    Colorfgbg,
    /// Nothing says it, and inside tmux an unknown background is taken as dark: a
    /// guess, wrong on a light terminal.
    TmuxFallback,
    /// Nothing says it, outside tmux: surfaces keep the terminal's own foreground.
    Unknown,
}

impl BackgroundSource {
    /// Why, in a few words, for `tde theme --check`.
    #[must_use]
    pub const fn why(self) -> &'static str {
        match self {
            Self::Setting => "theme.background",
            Self::Colorfgbg => "COLORFGBG",
            Self::TmuxFallback => "inside tmux, no COLORFGBG: assumed",
            Self::Unknown => "outside tmux, no COLORFGBG",
        }
    }
}

/// `theme.preset`: where the colors tde does not find in `theme:` come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreset {
    /// tde's own measured palette, dark or light by `theme.background`, when the
    /// terminal draws truecolor and the background is known; the terminal's own
    /// colors otherwise (256 colors, or a background nothing named).
    #[default]
    Auto,
    /// tde's palette always: truecolor draws its colors, 256 colors its fallback
    /// slots, and an unknown background is dark.
    Tde,
    /// The terminal's own colors (the ANSI slots), as tde drew before there was a
    /// palette. The way out for a palette that follows wallust or a color scheme.
    Terminal,
}

impl ThemePreset {
    /// Whether this is `auto`.
    pub const fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }

    /// The name in the config.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tde => "tde",
            Self::Terminal => "terminal",
        }
    }
}

/// Which colors a theme started from, and why: what `tde theme` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetUse {
    /// The palette in use: `Some(bg)` is tde's, for that background; `None` is the
    /// terminal's own colors.
    pub palette: Option<Background>,
    /// Why, in a phrase.
    pub why: &'static str,
}

impl fmt::Display for PresetUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.palette {
            Some(Background::Dark) => write!(f, "tde (dark): {}", self.why),
            Some(Background::Light) => write!(f, "tde (light): {}", self.why),
            None => write!(f, "terminal: {}", self.why),
        }
    }
}

/// `theme.background`: `auto` (the default), `dark` or `light`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundSetting {
    /// Ask `COLORFGBG`. Otherwise, inside tmux, dark (as tmux itself treats an
    /// unknown background); outside tmux, the terminal's own foreground. tmux's
    /// `#{client_theme}` is not asked: it has been seen to say `light` for a dark
    /// terminal.
    #[default]
    Auto,
    /// A dark background.
    Dark,
    /// A light background.
    Light,
}

impl BackgroundSetting {
    /// Whether this is `auto`.
    pub const fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }

    /// The background to draw for, from this setting and the environment `var`.
    /// `None` means the terminal's own foreground: `auto` outside tmux, where
    /// nothing remaps it and nothing said.
    pub fn resolve(self, var: impl Fn(&str) -> Option<String>) -> Option<Background> {
        self.resolve_why(var).0
    }

    /// [`BackgroundSetting::resolve`], with where the answer came from.
    pub fn resolve_why(
        self,
        var: impl Fn(&str) -> Option<String>,
    ) -> (Option<Background>, BackgroundSource) {
        match self {
            Self::Dark => (Some(Background::Dark), BackgroundSource::Setting),
            Self::Light => (Some(Background::Light), BackgroundSource::Setting),
            Self::Auto => {
                if let Some(bg) = var("COLORFGBG")
                    .as_deref()
                    .and_then(Background::from_colorfgbg)
                {
                    return (Some(bg), BackgroundSource::Colorfgbg);
                }
                // Inside tmux, tmux's own rule: an unknown background is dark.
                if var("TMUX").is_some_and(|t| !t.is_empty()) {
                    (Some(Background::Dark), BackgroundSource::TmuxFallback)
                } else {
                    (None, BackgroundSource::Unknown)
                }
            }
        }
    }
}

impl Color {
    /// The color as a terminal of `depth` draws it: an RGB color on a 256-color
    /// terminal is the nearest slot of its palette ([`Rgb::nearest_256`]); at
    /// truecolor it is sent as it is. Slots (`colorN`) and ANSI colors are the same at
    /// both depths.
    #[must_use]
    pub fn for_depth(self, depth: ColorDepth) -> Self {
        match (self, depth) {
            (Self::Rgb(rgb), ColorDepth::Indexed256) => Self::Indexed(rgb.nearest_256()),
            (c, _) => c,
        }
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
        let mut names = vec!["default", "dim", "inverse"];
        names.extend(ANSI_NAMES);
        json_schema!({
            "description": "`default`, `dim` (default foreground, dim), `inverse` (for `bg.selected`: reverse video), one of the 16 ANSI color names, `color0` to `color255` (a 256-color palette slot), or a quoted \"#rrggbb\".",
            "anyOf": [
                { "type": "string", "enum": names },
                { "type": "string", "pattern": "^color(0|[1-9][0-9]?|1[0-9][0-9]|2[0-4][0-9]|25[0-5])$" },
                { "type": "string", "pattern": "^#[0-9a-fA-F]{6}$" }
            ]
        })
    }
}

/// A tint token set as `#rrggbb`, and what a 256-color terminal draws instead
/// ([`ThemeConfig::quantized_tints`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuantizedTint {
    /// The token, `bg.selected`.
    pub token: &'static str,
    /// What the config says.
    pub from: Rgb,
    /// The 256-color slot nearest it.
    pub slot: u8,
    /// What that slot is.
    pub to: Rgb,
    /// How far apart the two are, in OKLab ([`Rgb::delta_e`]).
    pub shift: f64,
}

impl fmt::Display for QuantizedTint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is {}, but this terminal draws 256 colors: it becomes color{} ({}), \
             {:.1} away; a tint this faint may shift or fold into the background",
            self.token, self.from, self.slot, self.to, self.shift
        )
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
    /// What `tde theme --check` lints against when it finds no palette: xterm's
    /// colors on `bg`, black text on white for a light one. A stand-in, not the
    /// terminal's own palette.
    #[must_use]
    pub fn stand_in(bg: Background) -> Self {
        match bg {
            Background::Dark => Self::XTERM,
            Background::Light => Self {
                foreground: Self::XTERM.ansi[0],
                background: Self::XTERM.ansi[15],
                ..Self::XTERM
            },
        }
    }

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

    /// Read a palette JSON in either shape: wallust's `colors.json`
    /// (`special.{foreground,background}` and `colors.color0` to `colors.color15`) or
    /// the flat shape templates write (`foreground`, `background`, `color0` to
    /// `color15` at the top level). Each value is `"#rrggbb"`. Other keys are ignored,
    /// because wallust owns that file and adds to it.
    pub fn from_wallust_json(json: &str) -> Result<Self, WallustError> {
        let doc: serde_json::Value = serde_json::from_str(json).map_err(WallustError::Json)?;
        let nested = doc.get("special").is_some() || doc.get("colors").is_some();
        let get = |group: &str, name: &str| -> Result<Rgb, WallustError> {
            let (key, value) = if nested {
                (
                    format!("{group}.{name}"),
                    doc.get(group).and_then(|v| v.get(name)),
                )
            } else {
                (name.to_owned(), doc.get(name))
            };
            let s = value
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| WallustError::Missing(key.clone()))?;
            Rgb::parse_hex(s).ok_or_else(|| WallustError::BadColor(key, s.to_owned()))
        };
        let mut ansi = [Rgb(0, 0, 0); 16];
        for (i, slot) in ansi.iter_mut().enumerate() {
            *slot = get("colors", &format!("color{i}"))?;
        }
        Ok(Self {
            ansi,
            foreground: get("special", "foreground")?,
            background: get("special", "background")?,
        })
    }

    /// Read and parse a palette file. Errors name the file.
    pub fn load(path: &Path) -> Result<Self, PaletteError> {
        let json = std::fs::read_to_string(path).map_err(|source| PaletteError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::from_wallust_json(&json).map_err(|source| PaletteError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    /// The wallust palette in `cache_dir` (`$XDG_CACHE_HOME/wallust/`): `colors.json`
    /// when it parses, else the most recently modified `*.json` that does. `None`
    /// when there is no usable palette there.
    pub fn discover_in(cache_dir: &Path) -> Option<PathBuf> {
        let first = cache_dir.join("colors.json");
        if Self::load(&first).is_ok() {
            return Some(first);
        }
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(cache_dir)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json") && p.is_file())
            .filter(|p| Self::load(p).is_ok())
            .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
            .collect();
        found.sort();
        found.pop().map(|(_, p)| p)
    }

    /// [`Self::discover_in`] the user's wallust cache. Read only.
    pub fn discover() -> Option<PathBuf> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(dirs::cache_dir)?;
        Self::discover_in(&cache.join("wallust"))
    }
}

/// A palette file that tde cannot use.
#[derive(Debug, thiserror::Error)]
pub enum PaletteError {
    /// The file could not be read.
    #[error("reading palette {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not a usable palette.
    #[error("palette {}: {source}", path.display())]
    Parse {
        /// The file.
        path: PathBuf,
        /// Why.
        source: WallustError,
    },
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
    /// `status.silent`: working, but silent past `status.silent_after` (decision 50).
    pub status_silent: Color,
    /// `status.warn`: a warning tone, not a state: a quota getting close, a refusal.
    pub status_warn: Color,
    /// `status.idle`
    pub status_idle: Color,
    /// `status.error`
    pub status_error: Color,
    /// `status.quiet`
    pub status_quiet: Color,
    /// `border.focus`: the focused section's frame and title, where a surface has
    /// more than one section to move between (the dashboard's cards and its "needs a
    /// decision" column, configure's panes; in the date picker, the focused
    /// section's name); also the portal's rule under its tabs and the `NORMAL` badge.
    pub border_focus: Color,
    /// `accent`
    pub accent: Color,
    /// `selection`: the `●` that marks a row in the selection. Separate from `accent`
    /// so the mark does not depend on telling two palette colors apart.
    pub selection: Color,
    /// `mark`: a bookmark's mark letter, in the bookmarks pane and on bookmarked
    /// rows (decision 31). Yellow by default.
    pub mark: Color,
    /// `text.body`: body text, and every foreground a token draws as `default` or
    /// `dim`. An explicit color by default ([`DARK_TEXT`], [`LIGHT_TEXT`]), so
    /// tmux's inactive `window-style` cannot grey it; `default` draws the
    /// terminal's own foreground.
    pub text: Color,
    /// `text.muted`
    pub text_muted: Color,
    /// `text.faint`: decoration only, never information: frames, rules and the `·`
    /// and `│` between fields. Fainter than `text.muted`, measured at 3:1 (a part of
    /// the UI) and not the 4.5:1 of text. Follows `text.muted` unless tde's own
    /// palette is at truecolor, or it is set.
    pub text_faint: Color,
    /// `bg.selected`: the selected row.
    pub bg_selected: Color,
    /// `bg.focus`: the background of the focused section, inside its frame. `default`
    /// (the default) draws no fill, so a light or dark palette looks right; the frame
    /// in `border.focus` marks the section either way.
    pub bg_focus: Color,
    /// `bg.attention`: the wash under a row or card that needs you (blocked or in
    /// error). `default` (the default) draws none; the state glyph and word are the
    /// cue. A tint adds one that does not depend on hue. The selected row's fill
    /// wins over it under the cursor.
    pub bg_attention: Color,
    /// `text.selected`: every text on the selected row's fill (and the active mode
    /// tab). Muted and status colors give way to it there, since a palette color on
    /// a palette-colored fill is the worst case for legibility; the state glyph
    /// still tells states apart. The default foreground by default.
    pub text_selected: Color,
    /// `syntax.comment`: Comments. Default the muted grey: `color247`, or `color240` on a
    /// light background (as `text.muted`).
    pub syntax_comment: Color,
    /// `syntax.keyword`: Keywords and storage (`fn`, `let`, `if`). Default blue (ANSI 4).
    pub syntax_keyword: Color,
    /// `syntax.string`: Strings and inline code. Default green (ANSI 2).
    pub syntax_string: Color,
    /// `syntax.number`: Numbers and constants (`true`, `None`). Default cyan (ANSI 6).
    pub syntax_number: Color,
    /// `syntax.function`: Function names. Default magenta (ANSI 5).
    pub syntax_function: Color,
    /// `syntax.type`: Type names. Default cyan (ANSI 6).
    pub syntax_type: Color,
}

impl Default for Theme {
    /// The default theme: ANSI colors, with slots 136 (silent), 208 (warn) and 247
    /// (muted, comments).
    ///
    /// `bg.selected` is `inverse`, reverse video: the fill is the terminal's
    /// foreground and `text.selected` (`default`) draws on it in the terminal's
    /// background. That pair is the palette's own main contrast, so it reads in any
    /// palette. A palette color as the fill cannot: the default foreground vanished
    /// on a pastel blue, the background on xterm's dark one. ANSI 0 is never the
    /// fill either: it is the terminal background in most palettes. `status.quiet` is
    /// the default foreground, dim: a palette may set ANSI 7 and 8 anywhere (some
    /// invert them), but the foreground is always readable. `text.muted` is grey
    /// 256-color slot 247 ([`DEFAULT_MUTED`]), not dim: dim measured 3.9:1 on the
    /// screenshots' background, short of the 4.5:1 that secondary text needs. `selection`
    /// is the foreground, bold. `status.idle` follows the foreground so its glyph does
    /// not vanish into the fill. Status colors follow decision 50: blocked
    /// and error share red and differ by glyph, working is yellow, done is green.
    fn default() -> Self {
        Self::on(None)
    }
}

impl Theme {
    /// The default theme for a terminal whose background is `bg`: `text.body` is
    /// [`DARK_TEXT`] or [`LIGHT_TEXT`], and `text.muted` [`LIGHT_MUTED`] on a light
    /// one. `None` (the background is unknown) draws `text.body` in the terminal's
    /// own foreground, as [`Theme::default`] does.
    pub fn on(bg: Option<Background>) -> Self {
        let (text, text_muted) = match bg {
            None => (Color::Default, DEFAULT_MUTED),
            Some(Background::Dark) => (DARK_TEXT, DEFAULT_MUTED),
            Some(Background::Light) => (LIGHT_TEXT, LIGHT_MUTED),
        };
        Self {
            text,
            status_blocked: Color::Ansi(1),
            status_done: Color::Ansi(2),
            status_working: Color::Ansi(3),
            // A dimmed yellow is outside the 16 ANSI colors: 256-color slot 136.
            status_silent: DEFAULT_SILENT,
            // Orange, a 256-color slot.
            status_warn: DEFAULT_WARN,
            status_idle: Color::Default,
            status_error: Color::Ansi(1),
            status_quiet: Color::Dim,
            border_focus: Color::Ansi(4),
            accent: Color::Ansi(5),
            selection: Color::Default,
            mark: Color::Ansi(3),
            text_muted,
            text_faint: text_muted,
            bg_selected: Color::Inverse,
            bg_focus: Color::Default,
            bg_attention: Color::Default,
            text_selected: Color::Default,
            // Syntax colors in previews: the palette's own, so they follow the
            // terminal's light or dark scheme; comments in the muted grey, the light
            // one on a light background.
            syntax_comment: text_muted,
            // Off the colors that mean something else here: magenta is the accent
            // (a Markdown heading), yellow is working and dirty. Numbers share cyan
            // with types; functions take magenta, never on a heading's line.
            syntax_keyword: Color::Ansi(4),
            syntax_string: Color::Ansi(2),
            syntax_number: Color::Ansi(6),
            syntax_function: Color::Ansi(5),
            syntax_type: Color::Ansi(6),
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
    /// The ratio models `dim`, which terminals render differently.
    pub estimate: bool,
    /// The color is tde's own 256-color default, not one you set: a warning that does
    /// not fail `tde theme --check` (a dim yellow `status.silent` can fall short on
    /// white). Set the token to a color that reads on your palette to clear it.
    pub advisory: bool,
}

impl Finding {
    /// What was measured, without the advice [`Display`](fmt::Display) adds to a
    /// default: for a stand-in palette, where "your palette" would be wrong.
    #[must_use]
    pub fn measured(&self) -> String {
        let mut s = format!(
            "{} on {} is {:.2}:1, needs at least {:.1}:1",
            self.fg, self.bg, self.ratio, self.min
        );
        if self.estimate {
            s.push_str(" (dim, estimated)");
        }
        s
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.measured())?;
        if self.advisory {
            f.write_str(" (tde's default; set it to a color that reads on your palette)")?;
        }
        Ok(())
    }
}

impl Theme {
    /// The color for a state.
    pub const fn status(&self, state: State) -> Color {
        match state {
            State::Blocked => self.status_blocked,
            State::Done => self.status_done,
            State::Working => self.status_working,
            State::Silent => self.status_silent,
            State::Idle => self.status_idle,
            State::Error => self.status_error,
            State::Quiet => self.status_quiet,
        }
    }

    /// tde's own palette for `bg` as a terminal of `depth` draws it. At truecolor, the
    /// measured colors; at 256, the same colors quantized, except the tokens that have
    /// a hand-picked slot (body, muted, blocked, done, working, accent, border, mark),
    /// which read better than the nearest slot to the RGB would.
    ///
    /// `bg.selected` and `text.selected` stay `inverse` and the default: the selected
    /// row is a reverse-video fill of the body text, and a text color that is not the
    /// terminal's own would be drawn on that fill.
    #[must_use]
    pub fn tde(bg: Background, depth: ColorDepth) -> Self {
        let dark = bg == Background::Dark;
        // (dark, light) for each token.
        let rgb = |d: u32, l: u32| {
            let h = if dark { d } else { l };
            Color::Rgb(Rgb((h >> 16) as u8, (h >> 8) as u8, h as u8))
        };
        let accent = rgb(0xd3_9c_ff, 0x8a_3f_c4);
        let muted = rgb(0x9e_9e_a8, 0x5c_5c_66);
        let blocked = rgb(0xff_6b_9a, 0xc8_14_4f);
        let mut t = Self {
            text: rgb(0xd4_d4_dc, 0x26_26_2c),
            text_muted: muted,
            // Fainter than the muted grey: 3.2:1 on the dark background, 3.4:1 on the
            // light one. At 256 colors it is the muted slot (below).
            text_faint: rgb(0x6c_6c_78, 0x8a_8a_96),
            status_blocked: blocked,
            status_error: blocked,
            status_done: rgb(0x2f_d6_b4, 0x00_7c_67),
            status_working: rgb(0xf4_cf_57, 0x8a_61_00),
            status_silent: rgb(0xa8_9f_78, 0x71_6a_55),
            status_warn: rgb(0xff_8a_3d, 0xb5_47_00),
            status_quiet: rgb(0x8a_8a_96, 0x69_69_72),
            border_focus: rgb(0xa8_b4_ff, 0x4f_55_c9),
            accent,
            mark: rgb(0x79_d0_ff, 0x0b_6f_a4),
            syntax_comment: muted,
            syntax_keyword: rgb(0x82_aa_ff, 0x2f_5f_d0),
            syntax_string: rgb(0xa6_da_95, 0x2b_7a_2b),
            syntax_number: rgb(0xf5_a9_7f, 0xa0_4a_00),
            syntax_function: accent,
            syntax_type: rgb(0x7d_d3_e4, 0x00_6f_87),
            ..Self::on(Some(bg))
        };
        if depth == ColorDepth::TrueColor {
            // The selected row is a tint that keeps its state colors, and the focused
            // section a fainter panel. At 256 colors the nearest slot would be a
            // guess at a subtle fill: `inverse` and no fill stay.
            t.bg_selected = rgb(0x2e_32_50, 0xd5_dc_f6);
            t.bg_focus = rgb(0x25_27_3a, 0xf2_f3_f8);
            // A rose wash for what needs you: not the blocked color, a tint of it.
            t.bg_attention = rgb(0x3b_22_33, 0xfb_e3_ea);
        }
        if depth == ColorDepth::Indexed256 {
            t = t.for_depth(depth);
            let slot = |d: u8, l: u8| Color::Indexed(if dark { d } else { l });
            t.text = slot(252, 235);
            t.text_muted = slot(247, 240);
            t.text_faint = t.text_muted;
            t.syntax_comment = t.text_muted;
            t.status_blocked = slot(204, 161);
            t.status_error = t.status_blocked;
            t.status_done = slot(43, 29);
            t.status_working = slot(221, 94);
            t.accent = slot(183, 98);
            t.syntax_function = t.accent;
            t.border_focus = slot(147, 62);
            t.mark = slot(117, 25);
        }
        t
    }

    /// The theme a surface draws: `config`'s `preset` picks the base (tde's palette or
    /// the terminal's own colors, see [`ThemePreset`]) for background `bg` and `depth`, and
    /// every token the config sets is laid over it. With it, why the base was chosen.
    #[must_use]
    pub fn resolve(
        config: &ThemeConfig,
        bg: Option<Background>,
        depth: ColorDepth,
    ) -> (Self, PresetUse) {
        let (palette, why) = match (config.preset, depth, bg) {
            (ThemePreset::Terminal, ..) => (None, "theme.preset: terminal"),
            (ThemePreset::Tde, _, bg) => (
                Some(bg.unwrap_or(Background::Dark)),
                if bg.is_some() {
                    "theme.preset: tde"
                } else {
                    "theme.preset: tde, background unknown (dark)"
                },
            ),
            (ThemePreset::Auto, ColorDepth::TrueColor, Some(bg)) => (Some(bg), "truecolor"),
            (ThemePreset::Auto, ColorDepth::TrueColor, None) => {
                (None, "truecolor, but no background to choose by")
            }
            (ThemePreset::Auto, ColorDepth::Indexed256, _) => (None, "256 colors"),
        };
        let base = palette.map_or_else(|| Self::on(bg), |b| Self::tde(b, depth));
        (base.with_config(config), PresetUse { palette, why })
    }

    /// Every token with its color, in display order.
    pub fn tokens(&self) -> [(&'static str, Color); 25] {
        [
            ("status.blocked", self.status_blocked),
            ("status.done", self.status_done),
            ("status.working", self.status_working),
            ("status.silent", self.status_silent),
            ("status.warn", self.status_warn),
            ("status.idle", self.status_idle),
            ("status.error", self.status_error),
            ("status.quiet", self.status_quiet),
            ("border.focus", self.border_focus),
            ("accent", self.accent),
            ("selection", self.selection),
            ("mark", self.mark),
            ("text.body", self.text),
            ("text.muted", self.text_muted),
            ("text.faint", self.text_faint),
            ("bg.selected", self.bg_selected),
            ("bg.focus", self.bg_focus),
            ("bg.attention", self.bg_attention),
            ("text.selected", self.text_selected),
            ("syntax.comment", self.syntax_comment),
            ("syntax.keyword", self.syntax_keyword),
            ("syntax.string", self.syntax_string),
            ("syntax.number", self.syntax_number),
            ("syntax.function", self.syntax_function),
            ("syntax.type", self.syntax_type),
        ]
    }

    /// The default theme with the config's overrides applied, for an unknown
    /// background ([`Theme::from_config_on`] with `None`).
    pub fn from_config(config: &ThemeConfig) -> Self {
        Self::from_config_on(config, None)
    }

    /// The default theme for background `bg` ([`Theme::on`]) with the config's
    /// overrides applied.
    pub fn from_config_on(config: &ThemeConfig, bg: Option<Background>) -> Self {
        Self::on(bg).with_config(config)
    }

    /// `self` with every token the config sets laid over it.
    #[must_use]
    pub fn with_config(self, config: &ThemeConfig) -> Self {
        let mut t = self;
        let set = |slot: &mut Color, v: Option<Color>| {
            if let Some(c) = v {
                *slot = c;
            }
        };
        set(&mut t.status_blocked, config.status.blocked);
        set(&mut t.status_done, config.status.done);
        set(&mut t.status_working, config.status.working);
        set(&mut t.status_silent, config.status.silent);
        set(&mut t.status_warn, config.status.warn);
        set(&mut t.status_idle, config.status.idle);
        set(&mut t.status_error, config.status.error);
        set(&mut t.status_quiet, config.status.quiet);
        set(&mut t.border_focus, config.border.focus);
        set(&mut t.accent, config.accent);
        set(&mut t.selection, config.selection);
        set(&mut t.mark, config.mark);
        set(&mut t.text, config.text.body);
        set(&mut t.text_muted, config.text.muted);
        // A muted color the user chose is the grey they read by: frames follow it
        // unless they set `text.faint` too.
        if config.text.muted.is_some() {
            t.text_faint = t.text_muted;
        }
        set(&mut t.text_faint, config.text.faint);
        set(&mut t.bg_selected, config.bg.selected);
        set(&mut t.bg_focus, config.bg.focus);
        set(&mut t.bg_attention, config.bg.attention);
        set(&mut t.text_selected, config.text.selected);
        set(&mut t.syntax_comment, config.syntax.comment);
        set(&mut t.syntax_keyword, config.syntax.keyword);
        set(&mut t.syntax_string, config.syntax.string);
        set(&mut t.syntax_number, config.syntax.number);
        set(&mut t.syntax_function, config.syntax.function);
        set(&mut t.syntax_type, config.syntax.r#type);
        t
    }

    /// Lint the theme under `palette`. Empty means it passes.
    ///
    /// - `text.muted` and `status.quiet` are legible on the terminal background. A
    ///   color needs [`MIN_MUTED_CONTRAST`]; `dim` needs [`MIN_DIM_CONTRAST`] (an
    ///   estimate: the foreground blended halfway to the background).
    /// - The selection pairs: on the selected row's fill every text (muted, status,
    ///   accent and plain) is drawn in `text.selected`, so `text.selected` on
    ///   `bg.selected` needs [`MIN_MUTED_CONTRAST`]. A `dim` `text.selected` is drawn
    ///   at full foreground there, because a palette-colored fill leaves no room for
    ///   dim.
    /// - `bg.selected` stands out from the terminal background by
    ///   [`MIN_SELECTED_FILL_CONTRAST`], so the selected row is visible.
    /// - A `status.*` or `syntax.*` token set to a 256-color slot is legible on the
    ///   terminal background ([`MIN_DIM_CONTRAST`], the floor for glyphs and UI parts: the word
    ///   says the state too). Its RGB is fixed, so it can be measured on any palette;
    ///   the ANSI status colors are the palette's own and are not.
    /// - When `bg.focus` draws a fill, `text` (the default foreground) and
    ///   `text.muted` are legible on it: [`MIN_MUTED_CONTRAST`], or
    ///   [`MIN_DIM_CONTRAST`] for a `dim` `text.muted` (an estimate, blended toward
    ///   the fill).
    pub fn check(&self, palette: &Palette) -> Vec<Finding> {
        self.check_with(palette, &[])
    }

    /// [`Self::check`], knowing which tokens the config set (`set`, as
    /// [`ThemeConfig::set_names`] names them): a default 256-color token the user did
    /// not set is an advisory finding, and one they set is a failure.
    pub fn check_with(&self, palette: &Palette, set: &[&str]) -> Vec<Finding> {
        // `default` and `dim` as a foreground are drawn in `text.body`.
        let drawn = Palette {
            foreground: self.text.resolve(palette, Layer::Foreground),
            ..palette.clone()
        };
        let palette = &drawn;
        let selected = self.bg_selected.resolve(palette, Layer::Background);
        // A finding is advisory (a warning, never a failure) when every color in it
        // is tde's own default: only a color you set fails the check. `default` and
        // `dim` are drawn in `text.body`, so they are yours when `text.body` is.
        let tde_default =
            |name: &str, color: Color| !set.contains(&name) && self_default_is(name, color);
        let body_default = tde_default("text.body", self.text);
        let drawn_default = |name: &str, color: Color| {
            tde_default(name, color)
                && (body_default || !matches!(color, Color::Default | Color::Dim))
        };
        let mut out = Vec::new();
        // Body text, when it is a color of its own: tde's default is fixed RGB, so a
        // dark default on a light palette is a warning that names the fix.
        if !matches!(self.text, Color::Default | Color::Dim | Color::Inverse) {
            out.push(Finding {
                fg: "text.body",
                bg: "terminal background",
                ratio: self
                    .text
                    .resolve(palette, Layer::Foreground)
                    .contrast(palette.background),
                min: MIN_MUTED_CONTRAST,
                estimate: false,
                advisory: body_default,
            });
        }
        for (name, color) in [
            ("text.muted", self.text_muted),
            ("status.quiet", self.status_quiet),
        ] {
            let behind = palette.background;
            let fg = color.resolve_on(palette, Layer::Foreground, behind);
            out.push(Finding {
                fg: name,
                bg: "terminal background",
                ratio: fg.contrast(behind),
                min: if color.is_dim() {
                    MIN_DIM_CONTRAST
                } else {
                    MIN_MUTED_CONTRAST
                },
                estimate: color.is_dim(),
                // tde's own grey is fixed RGB, and its `dim` is the body text
                // halved: on the wrong palette a warning until you set one.
                advisory: drawn_default(name, color),
            });
        }
        // Every color that carries a state, an accent or a mark is measured on the
        // background, ANSI and `default` ones included: a palette's own green or yellow
        // can vanish on its own background. The words and letters they color are text
        // (4.5:1); a border is a part of the UI (3:1).
        for (name, color) in self.tokens() {
            let min = match name {
                // Parts of the UI, not words: 3:1.
                "border.focus" | "text.faint" => MIN_DIM_CONTRAST,
                "status.quiet" => continue, // measured above, with `text.muted`
                n if n.starts_with("status.") || n == "accent" || n == "mark" => MIN_MUTED_CONTRAST,
                _ => continue,
            };
            out.push(Finding {
                fg: name,
                bg: "terminal background",
                ratio: color
                    .resolve_on(palette, Layer::Foreground, palette.background)
                    .contrast(palette.background),
                min: if color.is_dim() {
                    MIN_DIM_CONTRAST
                } else {
                    min
                },
                estimate: color.is_dim(),
                advisory: drawn_default(name, color),
            });
        }
        for (name, color) in self.tokens() {
            if name.starts_with("syntax.") && matches!(color, Color::Indexed(_)) {
                out.push(Finding {
                    fg: name,
                    bg: "terminal background",
                    ratio: color
                        .resolve(palette, Layer::Foreground)
                        .contrast(palette.background),
                    min: MIN_DIM_CONTRAST,
                    estimate: false,
                    advisory: tde_default(name, color),
                });
            }
        }
        // On the fill, dim is lifted to the full foreground (see `Look::selected`);
        // `default` on an `inverse` fill is the terminal background (reverse video).
        let on_fill = match (self.bg_selected, self.text_selected) {
            (Color::Inverse, Color::Default | Color::Dim) => Color::Inverse,
            (_, c) if c.is_dim() => Color::Default,
            (_, c) => c,
        };
        out.push(Finding {
            fg: "text.selected",
            bg: "bg.selected",
            ratio: on_fill
                .resolve_on(palette, Layer::Foreground, selected)
                .contrast(selected),
            min: MIN_MUTED_CONTRAST,
            estimate: false,
            advisory: drawn_default("text.selected", self.text_selected)
                && tde_default("bg.selected", self.bg_selected),
        });
        // On a `#rrggbb` fill with no `text.selected` of its own the row keeps its state
        // colors and its muted text (`Look::keeps_state_on_selected`): they are measured
        // on the fill, state colors at the 3:1 of glyphs and parts (the word says the
        // state too), muted text at 4.5:1.
        if matches!(self.bg_selected, Color::Rgb(_))
            && matches!(self.text_selected, Color::Default | Color::Dim)
        {
            for (name, color, min) in [
                ("text.muted", self.text_muted, MIN_MUTED_CONTRAST),
                ("status.blocked", self.status_blocked, MIN_DIM_CONTRAST),
                ("status.done", self.status_done, MIN_DIM_CONTRAST),
                ("status.working", self.status_working, MIN_DIM_CONTRAST),
                ("status.silent", self.status_silent, MIN_DIM_CONTRAST),
                ("status.warn", self.status_warn, MIN_DIM_CONTRAST),
            ] {
                if color.is_dim() {
                    continue;
                }
                out.push(Finding {
                    fg: name,
                    bg: "bg.selected",
                    ratio: color
                        .resolve_on(palette, Layer::Foreground, selected)
                        .contrast(selected),
                    min,
                    estimate: false,
                    advisory: tde_default(name, color)
                        && tde_default("bg.selected", self.bg_selected),
                });
            }
        }
        out.push(Finding {
            fg: "bg.selected",
            bg: "terminal background",
            ratio: selected.contrast(palette.background),
            min: MIN_SELECTED_FILL_CONTRAST,
            estimate: false,
            advisory: tde_default("bg.selected", self.bg_selected),
        });
        // Inside the focused section the text sits on `bg.focus`, when it fills.
        if self.has_focus_fill() {
            let fill = self.bg_focus.resolve(palette, Layer::Background);
            for (name, color) in [("text.body", self.text), ("text.muted", self.text_muted)] {
                out.push(Finding {
                    fg: name,
                    bg: "bg.focus",
                    ratio: color
                        .resolve_on(palette, Layer::Foreground, fill)
                        .contrast(fill),
                    min: if color.is_dim() {
                        MIN_DIM_CONTRAST
                    } else {
                        MIN_MUTED_CONTRAST
                    },
                    estimate: color.is_dim(),
                    advisory: false,
                });
            }
        }
        // On the wash: body text, muted text, the accent and the colors of what needs
        // you (blocked, error) at 4.5:1. The other states show only as a glyph or a
        // word in a card's agent lines, so they are held to the 3:1 of glyphs.
        if self.has_attention_fill() {
            let fill = self.bg_attention.resolve(palette, Layer::Background);
            for (name, color, min) in [
                ("text.body", self.text, MIN_MUTED_CONTRAST),
                ("text.muted", self.text_muted, MIN_MUTED_CONTRAST),
                ("accent", self.accent, MIN_MUTED_CONTRAST),
                ("status.blocked", self.status_blocked, MIN_MUTED_CONTRAST),
                ("status.error", self.status_error, MIN_MUTED_CONTRAST),
                ("status.done", self.status_done, MIN_DIM_CONTRAST),
                ("status.working", self.status_working, MIN_DIM_CONTRAST),
                ("status.silent", self.status_silent, MIN_DIM_CONTRAST),
                ("status.warn", self.status_warn, MIN_DIM_CONTRAST),
            ] {
                if color.is_dim() {
                    continue;
                }
                out.push(Finding {
                    fg: name,
                    bg: "bg.attention",
                    ratio: color
                        .resolve_on(palette, Layer::Foreground, fill)
                        .contrast(fill),
                    min,
                    estimate: false,
                    advisory: tde_default(name, color)
                        && tde_default("bg.attention", self.bg_attention),
                });
            }
        }
        out.retain(|f| f.ratio < f.min);
        out
    }

    /// The theme as a terminal of `depth` draws it: each `#rrggbb` color becomes the
    /// nearest 256-color slot at [`ColorDepth::Indexed256`] and is kept at
    /// [`ColorDepth::TrueColor`]. Every other color is the same at both.
    #[must_use]
    pub fn for_depth(mut self, depth: ColorDepth) -> Self {
        for c in [
            &mut self.status_blocked,
            &mut self.status_done,
            &mut self.status_working,
            &mut self.status_silent,
            &mut self.status_warn,
            &mut self.status_idle,
            &mut self.status_error,
            &mut self.status_quiet,
            &mut self.border_focus,
            &mut self.accent,
            &mut self.selection,
            &mut self.mark,
            &mut self.text,
            &mut self.text_muted,
            &mut self.text_faint,
            &mut self.bg_selected,
            &mut self.bg_focus,
            &mut self.bg_attention,
            &mut self.text_selected,
            &mut self.syntax_comment,
            &mut self.syntax_keyword,
            &mut self.syntax_string,
            &mut self.syntax_number,
            &mut self.syntax_function,
            &mut self.syntax_type,
        ] {
            *c = c.for_depth(depth);
        }
        self
    }

    /// Every token drawn as `#rrggbb` (so at truecolor), with the 256-color slot it
    /// becomes at 256 colors. What `tde theme` and the configure swatch show beside
    /// each RGB value.
    pub fn rgb_at_256(&self) -> Vec<(&'static str, Rgb, u8)> {
        self.tokens()
            .into_iter()
            .filter_map(|(name, c)| match c {
                Color::Rgb(rgb) => Some((name, rgb, rgb.nearest_256())),
                _ => None,
            })
            .collect()
    }

    /// Whether `bg.focus` draws a fill: any color but `default` (and the attributes
    /// `dim` and `inverse`, which are not a fill color).
    pub const fn has_focus_fill(&self) -> bool {
        !matches!(self.bg_focus, Color::Default | Color::Dim | Color::Inverse)
    }

    /// Whether `bg.attention` draws a wash: any color but `default` (and the
    /// attributes `dim` and `inverse`, which are not a fill color).
    pub const fn has_attention_fill(&self) -> bool {
        !matches!(
            self.bg_attention,
            Color::Default | Color::Dim | Color::Inverse
        )
    }

    /// Token pairs that must be told apart but resolve, under `palette`, to colors
    /// closer than [`SIMILAR_DELTA_E`]: `selection` against `accent`, the status
    /// colors against each other, and (when it fills) `bg.focus` against
    /// `bg.selected`, or the selected row vanishes in the focused section. `blocked`
    /// and `error` share a color on purpose (decision 50: they differ by glyph) and
    /// are not compared.
    pub fn similar(&self, palette: &Palette) -> Vec<Similar> {
        self.similar_with(palette, &[])
    }

    /// [`Theme::similar`], knowing which tokens the config `set`: a pair of tde's
    /// own defaults drawn in the body text (`status.idle` and `status.quiet`, the
    /// text and its dim, told apart by the attribute on purpose) is marked
    /// [`Similar::defaults`], a note rather than a warning. Default ANSI colors a
    /// palette squeezes together stay a warning: that is the palette's to fix.
    #[must_use]
    pub fn similar_with(&self, palette: &Palette, set: &[&str]) -> Vec<Similar> {
        // `default` and `dim` as a foreground are drawn in `text.body`.
        let drawn = Palette {
            foreground: self.text.resolve(palette, Layer::Foreground),
            ..palette.clone()
        };
        let palette = &drawn;
        let own = |n: &str, c: Color| !set.contains(&n) && self_default_is(n, c);
        let body = own("text.body", self.text);
        let fg = |c: Color| c.resolve(palette, Layer::Foreground);
        let token = |n: &str| {
            self.tokens()
                .into_iter()
                .find(|(t, _)| *t == n)
                .map_or(Color::Default, |(_, c)| c)
        };
        // `mark` is a yellow letter, `working` a yellow word, and a bookmarked row
        // must not read as a working one; the focus border is not the accent.
        // Two of tde's own defaults told apart by something other than their color on
        // purpose: the body text and its dim (`default`, `dim`), or the preset's
        // measured colors, which a palette cannot change and the glyph and word carry.
        let by_design = |a: &str, ca: Color, b: &str, cb: Color| {
            body && own(a, ca)
                && own(b, cb)
                && [ca, cb]
                    .iter()
                    .all(|c| matches!(c, Color::Default | Color::Dim | Color::Rgb(_)))
        };
        let mut pairs: Vec<(&'static str, Color, &'static str, Color)> = vec![
            ("selection", self.selection, "accent", self.accent),
            ("mark", self.mark, "status.working", self.status_working),
            ("accent", self.accent, "border.focus", self.border_focus),
        ];
        let states: Vec<(&'static str, Color)> = self
            .tokens()
            .into_iter()
            .filter(|(n, _)| n.starts_with("status."))
            .collect();
        for (i, &(a, ca)) in states.iter().enumerate() {
            for &(b, cb) in &states[i + 1..] {
                if (a, b) != ("status.blocked", "status.error") {
                    pairs.push((a, ca, b, cb));
                }
            }
        }
        let mut out: Vec<Similar> = pairs
            .into_iter()
            .filter_map(|(a, ca, b, cb)| {
                let distance = fg(ca).delta_e(fg(cb));
                (distance < SIMILAR_DELTA_E).then_some(Similar {
                    a,
                    b,
                    distance,
                    vision: None,
                    defaults: by_design(a, ca, b, cb),
                })
            })
            .collect();
        if self.has_focus_fill() {
            let bg = |c: Color| c.resolve(palette, Layer::Background);
            let distance = bg(self.bg_focus).delta_e(bg(self.bg_selected));
            if distance < SIMILAR_DELTA_E {
                out.push(Similar {
                    a: "bg.focus",
                    b: "bg.selected",
                    distance,
                    vision: None,
                    // The preset's own panel and tint are close on purpose: the row
                    // is told by its `▌`, bold and fill, which a panel does not have.
                    defaults: by_design("bg.focus", self.bg_focus, "bg.selected", self.bg_selected),
                });
            }
        }
        // The wash is a hint under a row, not a mark of its own: the cursor's row on
        // it is told by `▌`, bold and the tint, so a wash close to the tint or the
        // panel is the preset's own doing and a note.
        if self.has_attention_fill() {
            let bg = |c: Color| c.resolve(palette, Layer::Background);
            let mut others = vec![("bg.selected", self.bg_selected)];
            if self.has_focus_fill() {
                others.push(("bg.focus", self.bg_focus));
            }
            for (name, color) in others {
                let distance = bg(self.bg_attention).delta_e(bg(color));
                if distance < SIMILAR_DELTA_E {
                    out.push(Similar {
                        a: "bg.attention",
                        b: name,
                        distance,
                        vision: None,
                        defaults: by_design("bg.attention", self.bg_attention, name, color),
                    });
                }
            }
        }
        // The five states are told apart by color, so told apart as a viewer with
        // protan or deutan vision sees them. `error` is blocked's color on purpose,
        // and `idle` and `quiet` are the body text and its dim.
        let seen: Vec<(&'static str, Color)> =
            STATE_COLORS.iter().map(|n| (*n, token(n))).collect();
        for vision in Vision::ALL {
            for (i, &(a, ca)) in seen.iter().enumerate() {
                for &(b, cb) in &seen[i + 1..] {
                    let distance = fg(ca).simulate(vision).delta_e(fg(cb).simulate(vision));
                    if distance < SIMILAR_DELTA_E {
                        out.push(Similar {
                            a,
                            b,
                            distance,
                            vision: Some(vision),
                            defaults: by_design(a, ca, b, cb),
                        });
                    }
                }
            }
        }
        out
    }

    /// The colors the config gives icons (`icons.kinds`, `icons.programs`) and the
    /// brand colors of the agents tde knows (`extra`: a name and a color each),
    /// against the state colors: an icon the color of `working` says "working".
    /// Pairs closer than [`SIMILAR_DELTA_E`] draw a warning.
    #[must_use]
    pub fn icon_clashes(&self, palette: &Palette, extra: &[(String, Color)]) -> Vec<IconClash> {
        let drawn = Palette {
            foreground: self.text.resolve(palette, Layer::Foreground),
            ..palette.clone()
        };
        let fg = |c: Color| c.resolve(&drawn, Layer::Foreground);
        let mut out = Vec::new();
        for (icon, ic) in extra {
            for name in STATE_COLORS {
                let sc = self
                    .tokens()
                    .into_iter()
                    .find(|(t, _)| t == &name)
                    .map_or(Color::Default, |(_, c)| c);
                let distance = fg(*ic).delta_e(fg(sc));
                if distance < SIMILAR_DELTA_E {
                    out.push(IconClash {
                        icon: icon.clone(),
                        state: name,
                        distance,
                    });
                }
            }
        }
        out
    }
}

/// The tokens the five states are drawn in, told apart by color.
const STATE_COLORS: [&str; 5] = [
    "status.blocked",
    "status.done",
    "status.working",
    "status.silent",
    "status.warn",
];

/// Whether `color` is what tde's own default theme sets for `token`: the user did not
/// choose it.
fn self_default_is(token: &str, color: Color) -> bool {
    let has = |t: Theme| t.tokens().iter().any(|(n, c)| *n == token && *c == color);
    [None, Some(Background::Dark), Some(Background::Light)]
        .into_iter()
        .any(|bg| has(Theme::on(bg)))
        || [Background::Dark, Background::Light].into_iter().any(|bg| {
            [ColorDepth::TrueColor, ColorDepth::Indexed256]
                .into_iter()
                .any(|d| has(Theme::tde(bg, d)))
        })
}

/// Two tokens that resolve to nearly the same color: a warning, not a failure.
#[derive(Debug, Clone, PartialEq)]
pub struct Similar {
    /// One token.
    pub a: &'static str,
    /// The other.
    pub b: &'static str,
    /// Their distance: OKLab ΔE × 100, as `vision` sees them when it is set.
    pub distance: f64,
    /// The color-vision deficiency under which the two are close, or `None` for
    /// normal vision.
    pub vision: Option<Vision>,
    /// Both are tde's defaults drawn in the body text (`default`, `dim`), told
    /// apart by the dim attribute: a note, not a warning.
    pub defaults: bool,
}

impl fmt::Display for Similar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.vision {
            None => write!(
                f,
                "{} and {} are nearly the same color (ΔE {:.1}, needs at least {:.0})",
                self.a, self.b, self.distance, SIMILAR_DELTA_E
            ),
            Some(v) => write!(
                f,
                "{} and {} look nearly the same with {} vision (ΔE {:.1}, needs at least {:.0})",
                self.a,
                self.b,
                v.name(),
                self.distance,
                SIMILAR_DELTA_E
            ),
        }
    }
}

/// An icon or brand color close to a state's color: the icon reads as the state.
#[derive(Debug, Clone, PartialEq)]
pub struct IconClash {
    /// The icon's name (`icons.kinds.project`, `icons.programs.claude`).
    pub icon: String,
    /// The state token it is close to.
    pub state: &'static str,
    /// OKLab ΔE × 100.
    pub distance: f64,
}

impl fmt::Display for IconClash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} and {} are nearly the same color (ΔE {:.1}, needs at least {:.0})",
            self.icon, self.state, self.distance, SIMILAR_DELTA_E
        )
    }
}

/// The `theme:` section of the config. Every token is optional and overrides the
/// default theme.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeConfig {
    /// A palette JSON (wallust's `colors.json` or the flat shape) to resolve ANSI colors
    /// with (for `tde theme --check`). Without it the lint uses a wallust palette if
    /// one is found, else xterm's. `~` is the home directory; a relative path is relative to this config file's
    /// directory. Read only, never written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    /// Whether the terminal's background is `dark` or `light`, for tde's default
    /// `text.body` and `text.muted`. `auto` (the default) reads `COLORFGBG`; when that
    /// is unset, it is dark inside tmux and the terminal's own foreground outside it.
    #[serde(skip_serializing_if = "BackgroundSetting::is_auto")]
    pub background: BackgroundSetting,
    /// Where the colors you do not set come from: `auto` (the default) is tde's own
    /// measured palette, dark or light by `background`, when the terminal draws
    /// truecolor and the background is known, and the terminal's own colors
    /// otherwise; `tde` is the palette always (at 256 colors, its fallback slots);
    /// `terminal` is the terminal's own colors, as before the palette. A token set
    /// here wins over any preset.
    #[serde(skip_serializing_if = "ThemePreset::is_auto")]
    pub preset: ThemePreset,
    /// `status.*` tokens.
    pub status: StatusColors,
    /// `border.*` tokens.
    pub border: BorderColors,
    /// `accent`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Color>,
    /// `selection`: the mark on rows in the selection (default: foreground, bold).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<Color>,
    /// `mark`: a bookmark's mark letter (default: yellow).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<Color>,
    /// `text.*` tokens.
    pub text: TextColors,
    /// `bg.*` tokens.
    pub bg: BgColors,
    /// `syntax.*` tokens: code in previews (a README, its code blocks). `default`
    /// draws that kind as plain text.
    pub syntax: SyntaxColors,
}

impl ThemeConfig {
    /// Every token the config sets, with its key as written (`status.silent`).
    fn set_tokens(&self) -> [(&'static str, Option<Color>); 25] {
        [
            ("status.blocked", self.status.blocked),
            ("status.done", self.status.done),
            ("status.working", self.status.working),
            ("status.silent", self.status.silent),
            ("status.warn", self.status.warn),
            ("status.idle", self.status.idle),
            ("status.error", self.status.error),
            ("status.quiet", self.status.quiet),
            ("border.focus", self.border.focus),
            ("accent", self.accent),
            ("selection", self.selection),
            ("mark", self.mark),
            ("text.body", self.text.body),
            ("text.muted", self.text.muted),
            ("text.faint", self.text.faint),
            ("bg.selected", self.bg.selected),
            ("bg.focus", self.bg.focus),
            ("bg.attention", self.bg.attention),
            ("text.selected", self.text.selected),
            ("syntax.comment", self.syntax.comment),
            ("syntax.keyword", self.syntax.keyword),
            ("syntax.string", self.syntax.string),
            ("syntax.number", self.syntax.number),
            ("syntax.function", self.syntax.function),
            ("syntax.type", self.syntax.r#type),
        ]
    }

    /// The tokens the config sets, by name (`status.silent`).
    pub fn set_names(&self) -> Vec<&'static str> {
        self.set_tokens()
            .into_iter()
            .filter_map(|(n, c)| c.map(|_| n))
            .collect()
    }

    /// The tint tokens (`bg.selected`, `bg.focus`, `bg.attention`) the config sets as
    /// `#rrggbb`, each with the slot a 256-color terminal draws it as. A tint is a few
    /// percent off the background, so the nearest slot can shift it or fold it into the
    /// background: `tde theme --check` warns when the terminal draws at 256 colors.
    pub fn quantized_tints(&self) -> Vec<QuantizedTint> {
        self.set_tokens()
            .into_iter()
            .filter(|(name, _)| matches!(*name, "bg.selected" | "bg.focus" | "bg.attention"))
            .filter_map(|(token, c)| match c {
                Some(Color::Rgb(from)) => {
                    let (slot, to) = from.quantized();
                    Some(QuantizedTint {
                        token,
                        from,
                        slot,
                        to,
                        shift: from.delta_e(to),
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// The checks the types cannot express: an ANSI color above 15 is an error naming
    /// its key. The parser never makes one (`color16` and up are 256-color slots), so
    /// this guards a config built in code; it is never masked down to a valid color,
    /// which would draw black where something else was asked for.
    pub fn validate(&self) -> Result<(), String> {
        for (key, color) in self.set_tokens() {
            if let Some(Color::Ansi(i)) = color
                && i > 15
            {
                return Err(format!(
                    "theme.{key}: ANSI color {i} is out of range (0 to 15); \
                     use `color{i}` for a 256-color slot"
                ));
            }
        }
        Ok(())
    }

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
    /// Working, but silent for `status.silent_after`. Default `color136` (dim
    /// yellow). Also accepted as `stalled`, its old
    /// name.
    #[serde(alias = "stalled", skip_serializing_if = "Option::is_none")]
    pub silent: Option<Color>,
    /// A warning tone, not a state: a quota getting close, a refused key. Default
    /// `color208` (orange).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn: Option<Color>,
    /// Waiting for input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<Color>,
    /// Failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Color>,
    /// Quiet or cached. Default `dim`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiet: Option<Color>,
}

/// `theme.border`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BorderColors {
    /// The focused section's frame and title (the dashboard's cards and column,
    /// configure's panes, the date picker's section names and the `▌` down the
    /// focused section, the headings of the narrow dashboard's sections), the
    /// portal's rule under its tabs and the `NORMAL` badge. Default blue (ANSI 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Color>,
}

/// `theme.text`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TextColors {
    /// Body text, and every token set to `default` or `dim` as a foreground.
    /// Default: `color252` on a dark background, `color235` on a light one (see
    /// `theme.background`), an explicit color so tmux's inactive `window-style`
    /// cannot grey it. `default` draws the terminal's own foreground.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Color>,
    /// Secondary text. Default `color247`, a grey (`text.selected` on the
    /// selected row's fill).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<Color>,
    /// Decoration only: frames, rules and the `·` and `│` between fields, never
    /// information. Fainter than `muted`; checked at 3:1, not 4.5:1. Default tde's
    /// own grey (`#6c6c78`, `#8a8a96` on a light background) at truecolor, otherwise
    /// `text.muted`; setting `text.muted` alone makes this follow it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faint: Option<Color>,
    /// Text on the selected row's fill, muted and status text included (default
    /// `default`: the terminal's foreground). Pick one that reads on `bg.selected`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Color>,
}

/// `theme.bg`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BgColors {
    /// The selected row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Color>,
    /// The background of the focused section, inside its frame. Default `default`:
    /// no fill. A dark grey such as `color236` or `"#1e2030"` suits a dark palette.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Color>,
    /// The wash under a row or card that needs you (blocked or in error). Default
    /// `default`: none; at truecolor the `tde` preset sets a rose tint. The selected
    /// row's fill wins under the cursor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention: Option<Color>,
}

/// `theme.syntax`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SyntaxColors {
    /// Comments. Default the muted grey: `color247`, or `color240` on a light
    /// background (as `text.muted`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<Color>,
    /// Keywords and storage (`fn`, `let`, `if`). Default blue (ANSI 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword: Option<Color>,
    /// Strings and inline code. Default green (ANSI 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string: Option<Color>,
    /// Numbers and constants (`true`, `None`). Default cyan (ANSI 6).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<Color>,
    /// Function names. Default magenta (ANSI 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<Color>,
    /// Type names. Default cyan (ANSI 6).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<Color>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn colorfgbg_names_the_background_by_its_last_field() {
        assert_eq!(Background::from_colorfgbg("15;0"), Some(Background::Dark));
        assert_eq!(Background::from_colorfgbg("0;15"), Some(Background::Light));
        assert_eq!(
            Background::from_colorfgbg("0;default;7"),
            Some(Background::Light)
        );
        assert_eq!(Background::from_colorfgbg("7;8"), Some(Background::Dark));
        assert_eq!(Background::from_colorfgbg("default"), None);
        assert_eq!(Background::from_colorfgbg(""), None);
        assert_eq!(Background::of(Rgb(0xff, 0xff, 0xff)), Background::Light);
        assert_eq!(Background::of(Rgb(0x1e, 0x1e, 0x2e)), Background::Dark);
    }

    #[test]
    fn auto_background_reads_colorfgbg_and_is_dark_only_inside_tmux() {
        let tmux = ("TMUX", "/private/sock,1,0");
        let auto = BackgroundSetting::Auto;
        assert_eq!(
            auto.resolve(vars(&[])),
            None,
            "outside tmux: the terminal's"
        );
        assert_eq!(
            auto.resolve(vars(&[("COLORFGBG", "0;15"), tmux])),
            Some(Background::Light),
            "COLORFGBG first"
        );
        assert_eq!(
            auto.resolve(vars(&[tmux])),
            Some(Background::Dark),
            "tmux's own rule: unknown is dark"
        );
        assert_eq!(
            auto.resolve(vars(&[("TMUX", "")])),
            None,
            "an empty $TMUX is not tmux"
        );
        for (set, want) in [
            (BackgroundSetting::Dark, Background::Dark),
            (BackgroundSetting::Light, Background::Light),
        ] {
            assert_eq!(
                set.resolve(vars(&[("COLORFGBG", "15;0"), tmux])),
                Some(want)
            );
        }
    }

    #[test]
    fn text_body_is_explicit_on_a_known_background_and_the_users_own_wins() {
        assert_eq!(Theme::on(None).text, Color::Default);
        let dark = Theme::on(Some(Background::Dark));
        assert_eq!((dark.text, dark.text_muted), (DARK_TEXT, DEFAULT_MUTED));
        let light = Theme::on(Some(Background::Light));
        assert_eq!((light.text, light.text_muted), (LIGHT_TEXT, LIGHT_MUTED));
        assert_eq!(light.syntax_comment, LIGHT_MUTED);
        assert_eq!(dark.syntax_comment, DEFAULT_MUTED);
        let config: ThemeConfig =
            serde_saphyr::from_str("background: light\ntext:\n  body: default\n").expect("yaml");
        assert_eq!(config.background, BackgroundSetting::Light);
        let t = Theme::from_config_on(&config, Some(Background::Light));
        assert_eq!((t.text, t.text_muted), (Color::Default, LIGHT_MUTED));
        let hex: ThemeConfig =
            serde_saphyr::from_str("text:\n  body: \"#e0e0e0\"\n").expect("yaml");
        let t =
            Theme::from_config_on(&hex, Some(Background::Dark)).for_depth(ColorDepth::Indexed256);
        assert!(matches!(t.text, Color::Indexed(_)), "{:?}", t.text);
    }

    #[test]
    fn the_light_defaults_read_on_white_and_the_dark_ones_warn_there() {
        let white = Palette {
            foreground: Rgb(0, 0, 0),
            background: Rgb(0xff, 0xff, 0xff),
            ..Palette::XTERM
        };
        let light = Theme::on(Some(Background::Light)).check(&white);
        assert!(
            !light
                .iter()
                .any(|f| matches!(f.fg, "text.body" | "text.muted" | "syntax.comment")),
            "{light:?}"
        );
        // Dark defaults on a light terminal: a warning naming the token, not a failure.
        let dark = Theme::on(Some(Background::Dark)).check(&white);
        let body = dark
            .iter()
            .find(|f| f.fg == "text.body")
            .expect("text.body");
        assert!(body.advisory, "{body:?}");
        // A body color you set that does not read fails.
        let set = Theme {
            text: Color::Indexed(255),
            ..Theme::on(Some(Background::Dark))
        }
        .check_with(&white, &["text.body"]);
        assert!(
            set.iter().any(|f| f.fg == "text.body" && !f.advisory),
            "{set:?}"
        );
        // Dark defaults on a dark palette: muted is not dimmed twice and reads.
        let mocha = Palette {
            background: Rgb(0x1e, 0x1e, 0x2e),
            ..Palette::XTERM
        };
        let ok = Theme::on(Some(Background::Dark)).check(&mocha);
        assert!(
            !ok.iter()
                .any(|f| f.fg == "text.body" || f.fg == "text.muted"),
            "{ok:?}"
        );
    }

    #[test]
    fn default_theme_uses_only_terminal_colors_and_the_dim_yellow() {
        for (token, color) in Theme::default().tokens() {
            assert!(
                matches!(
                    color,
                    Color::Default | Color::Dim | Color::Inverse | Color::Ansi(0..16)
                ) || (token == "status.silent" && color == DEFAULT_SILENT)
                    || (token == "status.warn" && color == DEFAULT_WARN)
                    || (matches!(token, "text.muted" | "text.faint" | "syntax.comment")
                        && color == DEFAULT_MUTED),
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
                status_quiet: Color::Ansi(15),
                ..Theme::default()
            };
            let findings: Vec<_> = theme
                .check(&Palette::XTERM)
                .into_iter()
                .filter(|f| f.fg == "bg.selected")
                .collect();
            assert_eq!(findings.len(), 1, "{bg_selected}: {findings:?}");
            assert_eq!(findings[0].bg, "terminal background");
            assert!((findings[0].ratio - 1.0).abs() < 1e-9);
        }
    }

    /// The findings that fail the check: tde's own defaults are advisory, so only a
    /// color the user set is in this list.
    fn hard_findings(theme: &Theme, palette: &Palette) -> Vec<Finding> {
        theme
            .check(palette)
            .into_iter()
            .filter(|f| !f.advisory)
            .collect()
    }

    /// The pairs that look alike to a viewer with normal vision.
    fn alike(similar: Vec<Similar>) -> Vec<Similar> {
        similar.into_iter().filter(|s| s.vision.is_none()).collect()
    }

    #[test]
    fn default_theme_passes_check_under_xterm() {
        assert_eq!(hard_findings(&Theme::default(), &Palette::XTERM), vec![]);
        // xterm's own red, blue and magenta are weak on its black: named, as warnings.
        let mut weak: Vec<_> = Theme::default()
            .check(&Palette::XTERM)
            .into_iter()
            .map(|f| f.fg)
            .collect();
        weak.sort_unstable();
        assert_eq!(
            weak,
            ["accent", "border.focus", "status.blocked", "status.error"]
        );
    }

    #[test]
    fn low_contrast_text_on_the_selected_fill_fails_check() {
        // A light fill under the light default foreground: every muted and status
        // text on the selected row is drawn in `text.selected`, so that is the pair.
        let theme = Theme {
            text_muted: Color::Ansi(8),
            bg_selected: Color::Ansi(7),
            status_quiet: Color::Ansi(15),
            ..Theme::default()
        };
        let findings = theme.check(&Palette::XTERM);
        let on_fill: Vec<_> = findings.iter().filter(|f| f.bg == "bg.selected").collect();
        assert_eq!(on_fill.len(), 1, "{findings:?}");
        assert_eq!(on_fill[0].fg, "text.selected");
        assert!(on_fill[0].ratio < MIN_MUTED_CONTRAST);
        assert!(!on_fill[0].estimate);
        // A dark `text.selected` fixes it, whatever text.muted is.
        let fixed = Theme {
            text_selected: Color::Ansi(0),
            ..theme
        };
        assert!(
            fixed
                .check(&Palette::XTERM)
                .iter()
                .all(|f| f.bg != "bg.selected"),
        );
    }

    #[test]
    fn selection_pairs_never_assume_ansi_7_is_grey() {
        // The inverted palette's ANSI 7 is dark: `text.selected: white` (7) on a blue
        // fill fails there.
        let theme = Theme {
            bg_selected: Color::Ansi(4),
            text_selected: Color::Ansi(7),
            ..Theme::default()
        };
        assert!(
            theme
                .check(&inverted())
                .iter()
                .any(|f| f.fg == "text.selected"),
        );
    }

    /// A pastel dark palette, invented: a light foreground and a light blue, the
    /// shape of many modern themes. The default foreground on its blue is ~1.5:1.
    fn pastel() -> Palette {
        let mut ansi = Palette::XTERM.ansi;
        ansi[4] = Rgb(0x8a, 0xb0, 0xf8);
        ansi[1] = Rgb(0xf0, 0x8a, 0xa8);
        Palette {
            ansi,
            foreground: Rgb(0xd0, 0xd8, 0xf0),
            background: Rgb(0x1c, 0x1c, 0x2c),
        }
    }

    #[test]
    fn the_inverse_fill_reads_in_every_palette_and_a_blue_one_does_not() {
        for p in [Palette::XTERM, inverted(), pastel()] {
            assert_eq!(hard_findings(&Theme::default(), &p), vec![], "{p:?}");
        }
        // The old blue fill with the default foreground: fine on xterm, gone on a
        // pastel blue (the 2026-11-21 screenshots).
        let blue = Theme {
            bg_selected: Color::Ansi(4),
            ..Theme::default()
        };
        assert!(hard_findings(&blue, &Palette::XTERM).is_empty());
        let f = blue.check(&pastel());
        assert!(
            f.iter()
                .any(|f| (f.fg, f.bg) == ("text.selected", "bg.selected") && f.ratio < 2.0),
            "{f:?}"
        );
        // `inverse` is the foreground as a fill and the background as text.
        let p = pastel();
        assert_eq!(Color::Inverse.resolve(&p, Layer::Background), p.foreground);
        assert_eq!(Color::Inverse.resolve(&p, Layer::Foreground), p.background);
        assert_eq!("inverse".parse::<Color>(), Ok(Color::Inverse));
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

    /// A generic inverted palette: ANSI 7 and 8 are dark, near the background, and ANSI
    /// 1 to 6 are close to one another. The foreground is light. Values are invented.
    fn inverted() -> Palette {
        let mut ansi = [Rgb(0x30, 0x30, 0x38); 16];
        ansi[0] = Rgb(0x20, 0x20, 0x28);
        for (i, slot) in ansi.iter_mut().enumerate().take(7).skip(1) {
            let i = u8::try_from(i).expect("small");
            *slot = Rgb(0x18 + i, 0x20 + i, 0x18 + i);
        }
        ansi[7] = Rgb(0x28, 0x23, 0x2f);
        ansi[8] = Rgb(0x3d, 0x35, 0x50);
        for slot in ansi.iter_mut().skip(9) {
            *slot = Rgb(0xa0, 0x90, 0x88);
        }
        Palette {
            ansi,
            foreground: Rgb(0xe6, 0xe0, 0xee),
            background: Rgb(0x3a, 0x2d, 0x5e),
        }
    }

    #[test]
    fn ansi_defaults_fail_on_an_inverted_palette_and_dim_passes() {
        let old = Theme {
            text_muted: Color::Ansi(7),
            status_quiet: Color::Ansi(8),
            ..Theme::default()
        };
        let failing: Vec<_> = old.check(&inverted()).into_iter().map(|f| f.fg).collect();
        assert!(failing.contains(&"text.muted"), "{failing:?}");
        assert!(failing.contains(&"status.quiet"), "{failing:?}");
        assert_eq!(hard_findings(&Theme::default(), &inverted()), vec![]);
        assert_eq!(hard_findings(&Theme::default(), &Palette::XTERM), vec![]);
    }

    #[test]
    fn quiet_defaults_to_dim_and_muted_to_a_grey_that_meets_aa() {
        let t = Theme::default();
        assert_eq!(t.text_muted, Color::Indexed(247));
        assert_eq!(t.status_quiet, Color::Dim);
        assert_eq!(t.selection, Color::Default);
        let grey = t.text_muted.resolve(&Palette::XTERM, Layer::Foreground);
        assert_eq!(grey, Rgb(0x9e, 0x9e, 0x9e));
        // The screenshots' background (Catppuccin Mocha) and xterm's.
        let mocha = grey.contrast(Rgb(0x1e, 0x1e, 0x2e));
        assert!((6.1..6.2).contains(&mocha), "{mocha}");
        let black = grey.contrast(Palette::XTERM.background);
        assert!((7.8..7.9).contains(&black), "{black}");
        // Dim, the old default, fell short there.
        let dim = Rgb(0xcd, 0xd6, 0xf4).blend_half(Rgb(0x1e, 0x1e, 0x2e));
        assert!(dim.contrast(Rgb(0x1e, 0x1e, 0x2e)) < MIN_MUTED_CONTRAST);
    }

    #[test]
    fn the_default_muted_grey_is_a_warning_on_a_light_palette_and_a_set_one_fails() {
        let light = Palette {
            foreground: Rgb(0, 0, 0),
            background: Rgb(0xff, 0xff, 0xff),
            ..Palette::XTERM
        };
        let muted = |set: &[&str]| -> Vec<Finding> {
            Theme::default()
                .check_with(&light, set)
                .into_iter()
                .filter(|f| f.fg == "text.muted")
                .collect()
        };
        let f = muted(&[]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].advisory && f[0].ratio < MIN_MUTED_CONTRAST, "{f:?}");
        let f = muted(&["text.muted"]);
        assert!(f.len() == 1 && !f[0].advisory, "{f:?}");
        let darker = Theme {
            text_muted: Color::Indexed(240),
            ..Theme::default()
        };
        assert!(darker.check(&light).iter().all(|f| f.fg != "text.muted"));
    }

    #[test]
    fn dim_is_the_foreground_halfway_to_what_it_is_drawn_on() {
        let p = Palette::XTERM;
        let on_bg = Color::Dim.resolve(&p, Layer::Foreground);
        assert_eq!(on_bg, Rgb(0x72, 0x72, 0x72));
        let on_white = Color::Dim.resolve_on(&p, Layer::Foreground, Rgb(255, 255, 255));
        assert_eq!(on_white, Rgb(0xf2, 0xf2, 0xf2));
        assert_eq!(Color::Dim.resolve(&p, Layer::Background), p.background);
        assert_eq!("dim".parse::<Color>(), Ok(Color::Dim));
        assert_eq!(Color::Dim.to_string(), "dim");
    }

    #[test]
    fn user_set_muted_still_wins() {
        let config = ThemeConfig {
            text: TextColors {
                muted: Some(Color::Ansi(7)),
                ..TextColors::default()
            },
            status: StatusColors {
                quiet: Some(Color::Ansi(8)),
                ..StatusColors::default()
            },
            selection: Some(Color::Ansi(3)),
            ..ThemeConfig::default()
        };
        let t = Theme::from_config(&config);
        assert_eq!(
            (t.text_muted, t.status_quiet, t.selection),
            (Color::Ansi(7), Color::Ansi(8), Color::Ansi(3))
        );
    }

    #[test]
    fn quiet_is_checked_against_both_backgrounds_and_dim_is_flagged_an_estimate() {
        let theme = Theme {
            status_quiet: Color::Rgb(Rgb(0x3a, 0x2d, 0x5f)),
            ..Theme::default()
        };
        let findings = theme.check(&inverted());
        let quiet: Vec<_> = findings.iter().filter(|f| f.fg == "status.quiet").collect();
        assert!(
            quiet.iter().any(|f| f.bg == "terminal background"),
            "{findings:?}"
        );
        assert!(quiet.iter().all(|f| !f.estimate));

        // A palette whose foreground is the background: dim cannot help.
        let flat = Palette {
            foreground: Rgb(0x50, 0x50, 0x50),
            background: Rgb(0x50, 0x50, 0x50),
            ..Palette::XTERM
        };
        let findings = Theme::default().check(&flat);
        assert!(findings.iter().any(|f| f.estimate), "{findings:?}");
        let est = findings.iter().find(|f| f.estimate).expect("an estimate");
        assert!(est.to_string().contains("dim, estimated"));
    }

    #[test]
    fn dim_between_two_and_three_to_one_on_the_background_is_reported() {
        // Foreground white on mid grey: the dim blend lands near 2.2:1.
        let p = Palette {
            foreground: Rgb(0xff, 0xff, 0xff),
            background: Rgb(0x80, 0x80, 0x80),
            ..Palette::XTERM
        };
        // `status.quiet` is dim by default (and `text.muted` when set so).
        let findings = Theme::default().check(&p);
        let muted = findings
            .iter()
            .find(|f| f.fg == "status.quiet" && f.bg == "terminal background")
            .expect("reported");
        assert!((2.0..3.0).contains(&muted.ratio), "{muted:?}");
        assert_eq!(muted.min, MIN_DIM_CONTRAST);
        assert!(muted.estimate);
        assert!(muted.to_string().contains("dim, estimated"));
    }

    #[test]
    fn dim_on_the_selected_fill_is_held_to_full_foreground() {
        // xterm, default `inverse` fill: the selection pair is the terminal's own
        // foreground and background, nothing on the fill is dim, so nothing fails.
        let on_fill: Vec<_> = Theme::default()
            .check(&Palette::XTERM)
            .into_iter()
            .filter(|f| f.bg == "bg.selected")
            .collect();
        assert_eq!(on_fill, vec![]);
        // A fill that swallows the foreground fails at 4.5:1, not as an estimate.
        let theme = Theme {
            bg_selected: Color::Ansi(15),
            ..Theme::default()
        };
        let f = theme.check(&Palette::XTERM);
        let m = f
            .iter()
            .find(|f| f.fg == "text.selected" && f.bg == "bg.selected")
            .expect("reported");
        assert_eq!(m.min, MIN_MUTED_CONTRAST);
        assert!(!m.estimate);
    }

    /// Only a color you set fails: a finding made of tde's defaults alone is
    /// advisory, `text.selected` on `bg.selected` and the dim `status.quiet`
    /// included, until you set one of its colors (`text.body` counts for `default`
    /// and `dim`).
    #[test]
    fn a_finding_of_defaults_only_is_advisory() {
        // tde's dark defaults on white: poor, but tde's.
        let white = Palette::stand_in(Background::Light);
        let dark = Theme::on(Some(Background::Dark));
        let findings = dark.check_with(&white, &[]);
        assert!(!findings.is_empty());
        assert!(findings.iter().all(|f| f.advisory), "{findings:?}");
        // `text.body` set: what is drawn in it is yours.
        let findings = dark.check_with(&white, &["text.body"]);
        assert!(
            findings
                .iter()
                .any(|f| f.fg == "status.quiet" && !f.advisory),
            "{findings:?}"
        );
        // A selected-row color set: that pair is yours.
        let findings = dark.check_with(&white, &["text.selected"]);
        let selected = findings.iter().find(|f| f.fg == "text.selected");
        assert!(selected.is_none_or(|f| !f.advisory), "{findings:?}");
    }

    /// `status.idle` and `status.quiet` are the body text and its dim on purpose:
    /// close in color, a note. Default ANSI colors a palette squeezes together stay
    /// a warning.
    #[test]
    fn body_text_and_its_dim_are_a_note_not_a_warning() {
        let flat = Palette {
            ansi: [Rgb(0x80, 0x80, 0x80); 16],
            foreground: Rgb(0x80, 0x80, 0x80),
            background: Rgb(0x80, 0x80, 0x80),
        };
        let all = Theme::on(None).similar_with(&flat, &[]);
        let pair = |a: &str, b: &str| all.iter().find(|w| (w.a, w.b) == (a, b));
        assert!(
            pair("status.idle", "status.quiet").is_some_and(|w| w.defaults),
            "{all:?}"
        );
        assert!(
            pair("status.blocked", "status.done").is_some_and(|w| !w.defaults),
            "{all:?}"
        );
        // Set one of them: a warning again.
        let set = Theme::on(None).similar_with(&flat, &["status.quiet"]);
        assert!(
            set.iter()
                .any(|w| (w.a, w.b) == ("status.idle", "status.quiet") && !w.defaults),
            "{set:?}"
        );
    }

    /// The near-same-color check resolves `dim` as the foreground halfway to the
    /// background (as the contrast check does), so `default` against `dim` has a real
    /// distance on a real palette. It once read 0 (both as the foreground), which made
    /// `status.idle` and `status.quiet` warn "distance 0" on tde's own defaults.
    #[test]
    fn default_and_dim_are_far_apart_on_a_real_palette_and_do_not_warn() {
        for bg in [Background::Dark, Background::Light] {
            let palette = Palette::stand_in(bg);
            let fg = |c: Color| c.resolve(&palette, Layer::Foreground);
            let distance = fg(Color::Default).delta_e(fg(Color::Dim));
            assert!(
                distance >= SIMILAR_DELTA_E,
                "{bg:?}: default and dim are {distance:.1} apart"
            );
            // Dim is the midpoint the contrast check models, not the foreground.
            assert_eq!(
                fg(Color::Dim),
                palette.foreground.blend_half(palette.background),
                "{bg:?}"
            );
            assert_ne!(fg(Color::Dim), fg(Color::Default), "{bg:?}");
            // With the defaults, idle (default) and quiet (dim) are not reported, on
            // any depth of the preset: neither as a warning nor as a note.
            for depth in [ColorDepth::Indexed256, ColorDepth::TrueColor] {
                let theme = Theme::tde(bg, depth);
                let all = theme.similar_with(&palette, &[]);
                assert!(
                    !all.iter().any(|w| {
                        [w.a, w.b].contains(&"status.idle") && [w.a, w.b].contains(&"status.quiet")
                    }),
                    "{bg:?} {depth:?}: {all:?}"
                );
            }
        }
    }

    #[test]
    fn similar_colors_warn_naming_both_tokens() {
        let warnings = alike(Theme::default().similar(&inverted()));
        assert!(
            warnings
                .iter()
                .any(|w| (w.a, w.b) == ("status.blocked", "status.done")),
            "{warnings:?}"
        );
        // blocked and error share red on purpose.
        assert!(
            !warnings
                .iter()
                .any(|w| (w.a, w.b) == ("status.blocked", "status.error"))
        );
        let theme = Theme {
            selection: Color::Ansi(5),
            ..Theme::default()
        };
        let w = alike(theme.similar(&Palette::XTERM));
        // `mark` is `working`'s yellow by default: that pair is named too.
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].to_string().contains("selection and accent"));
        assert_eq!(
            alike(Theme::default().similar(&Palette::XTERM))
                .iter()
                .map(|s| (s.a, s.b))
                .collect::<Vec<_>>(),
            [("mark", "status.working")]
        );
    }

    fn flat_json(extra: &str) -> String {
        let mut colors = String::new();
        for i in 0..16 {
            colors.push_str(&format!("\"color{i}\": \"#{i:02x}{i:02x}{i:02x}\","));
        }
        format!(r##"{{{colors} "background": "#101010", "foreground": "#f0f0f0"{extra}}}"##)
    }

    #[test]
    fn flat_palette_json_imports_like_the_nested_shape() {
        let p = Palette::from_wallust_json(&flat_json("")).expect("parses");
        assert_eq!(p.background, Rgb(0x10, 0x10, 0x10));
        assert_eq!(p.foreground, Rgb(0xf0, 0xf0, 0xf0));
        assert_eq!(p.ansi[15], Rgb(0x0f, 0x0f, 0x0f));
        let err =
            Palette::from_wallust_json(r##"{"background": "#000000"}"##).expect_err("incomplete");
        assert!(err.to_string().contains("color0"), "{err}");
    }

    #[test]
    fn discovery_prefers_colors_json_then_newest_parsable_json() {
        let dir = std::env::temp_dir().join(format!("tde-palette-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert_eq!(Palette::discover_in(&dir), None);
        assert_eq!(Palette::discover_in(&dir.join("absent")), None);

        std::fs::write(dir.join("broken.json"), "{").expect("write");
        std::fs::write(dir.join("notes.txt"), flat_json("")).expect("write");
        assert_eq!(Palette::discover_in(&dir), None);

        std::fs::write(dir.join("other.json"), flat_json("")).expect("write");
        assert_eq!(Palette::discover_in(&dir), Some(dir.join("other.json")));

        std::fs::write(dir.join("colors.json"), flat_json("")).expect("write");
        assert_eq!(Palette::discover_in(&dir), Some(dir.join("colors.json")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn indexed_colors_parse_print_and_resolve() {
        assert_eq!("color208".parse(), Ok(Color::Indexed(208)));
        assert_eq!(Color::Indexed(208).to_string(), "color208");
        // 0 to 15 are the ANSI colors, so there is one spelling of each.
        assert_eq!("color3".parse(), Ok(Color::Ansi(3)));
        assert_eq!(Color::Ansi(3).to_string(), "yellow");
        for bad in ["color256", "color", "color-1", "color08x"] {
            assert!(bad.parse::<Color>().is_err(), "{bad}");
        }
        // The cube and the gray ramp are the same on every palette.
        let p = Palette::XTERM;
        assert_eq!(
            Color::Indexed(208).resolve(&p, Layer::Foreground),
            Rgb(255, 135, 0)
        );
        assert_eq!(
            Color::Indexed(16).resolve(&p, Layer::Foreground),
            Rgb(0, 0, 0)
        );
        assert_eq!(
            Color::Indexed(231).resolve(&p, Layer::Foreground),
            Rgb(255, 255, 255)
        );
        assert_eq!(
            Color::Indexed(232).resolve(&p, Layer::Foreground),
            Rgb(8, 8, 8)
        );
        assert_eq!(
            Color::Indexed(255).resolve(&p, Layer::Foreground),
            Rgb(238, 238, 238)
        );
    }

    #[test]
    fn an_ansi_color_above_15_is_an_error_naming_the_key_never_masked() {
        let mut config = ThemeConfig::default();
        assert_eq!(config.validate(), Ok(()));
        config.status.silent = Some(Color::Ansi(17));
        let e = config.validate().expect_err("out of range");
        assert!(e.starts_with("theme.status.silent:"), "{e}");
        assert!(e.contains("17"), "{e}");
        // Ansi(17) & 0x0f would have been red (1).
        assert_ne!(
            Color::Ansi(17).resolve(&Palette::XTERM, Layer::Foreground),
            Palette::XTERM.ansi[1]
        );
        config.status.silent = None;
        config.accent = Some(Color::Ansi(16));
        assert!(
            config
                .validate()
                .expect_err("accent")
                .starts_with("theme.accent:")
        );
    }

    #[test]
    fn silent_is_a_dim_yellow() {
        let theme = Theme::default();
        assert_eq!(theme.status(State::Silent), Color::Indexed(136));
        assert_ne!(
            theme.status(State::Silent),
            Color::Indexed(208),
            "not orange"
        );
        assert_eq!(theme.tokens()[3].0, "status.silent");
        assert_eq!(
            theme.status_blocked,
            Color::Ansi(1),
            "ANSI colors stay valid"
        );
    }

    #[test]
    fn config_sets_silent_by_name_and_still_reads_the_old_stalled() {
        let config: ThemeConfig =
            serde_saphyr::from_str("status:\n  silent: color202\n").expect("parses");
        assert_eq!(
            Theme::from_config(&config).status_silent,
            Color::Indexed(202)
        );
        let config: ThemeConfig =
            serde_saphyr::from_str("status:\n  stalled: red\n").expect("parses");
        assert_eq!(Theme::from_config(&config).status_silent, Color::Ansi(1));
    }

    #[test]
    fn bg_focus_defaults_to_no_fill_and_parses_a_color() {
        assert_eq!(Theme::default().bg_focus, Color::Default);
        assert!(
            Theme::default()
                .tokens()
                .iter()
                .any(|(n, _)| *n == "bg.focus")
        );
        let config: ThemeConfig =
            serde_saphyr::from_str("bg:\n  focus: color236\n").expect("parses");
        assert_eq!(config.set_names(), vec!["bg.focus"]);
        assert_eq!(Theme::from_config(&config).bg_focus, Color::Indexed(236));
        let config: ThemeConfig =
            serde_saphyr::from_str("bg:\n  focus: \"#1e2030\"\n").expect("parses");
        assert_eq!(
            Theme::from_config(&config).bg_focus,
            Color::Rgb(Rgb(0x1e, 0x20, 0x30))
        );
    }

    #[test]
    fn bg_focus_keeps_any_color_it_is_set_to() {
        let rgb = Color::Rgb(Rgb(0x1e, 0x20, 0x30));
        for set in [
            Color::Indexed(236),
            Color::Indexed(250),
            rgb,
            Color::Ansi(4),
            Color::Ansi(8),
            Color::Default,
        ] {
            let theme = Theme {
                bg_focus: set,
                ..Theme::default()
            };
            assert_eq!(theme.has_focus_fill(), set != Color::Default, "{set}");
        }
    }

    #[test]
    fn bg_focus_equal_to_bg_selected_warns() {
        let theme = Theme {
            bg_focus: Color::Indexed(236),
            bg_selected: Color::Indexed(236),
            ..Theme::default()
        };
        let pair = |t: &Theme| {
            t.similar(&Palette::XTERM)
                .iter()
                .any(|w| (w.a, w.b) == ("bg.focus", "bg.selected"))
        };
        assert!(pair(&theme));
        // Distinct fills, or no focus fill at all, do not warn.
        assert!(!pair(&Theme {
            bg_selected: Color::Ansi(4),
            ..theme.clone()
        }));
        assert!(!pair(&Theme {
            bg_focus: Color::Default,
            bg_selected: Color::Default,
            ..theme
        }));
    }

    #[test]
    fn text_on_bg_focus_is_checked_when_it_fills() {
        let on_focus = |t: &Theme| -> Vec<&'static str> {
            t.check(&Palette::XTERM)
                .into_iter()
                .filter(|f| f.bg == "bg.focus")
                .map(|f| f.fg)
                .collect()
        };
        // No fill: nothing to check.
        assert!(on_focus(&Theme::default()).is_empty());
        // A dark grey under the default grey muted and xterm's white text reads.
        let dark = Theme {
            bg_focus: Color::Indexed(236),
            ..Theme::default()
        };
        assert!(
            on_focus(&dark).is_empty(),
            "{:?}",
            dark.check(&Palette::XTERM)
        );
        // A light grey fill: white text and the grey muted are both lost on it.
        let light = Theme {
            bg_focus: Color::Indexed(252),
            ..Theme::default()
        };
        assert_eq!(on_focus(&light), vec!["text.body", "text.muted"]);
        // A dim muted is held to the dim floor, as an estimate.
        let dim = Theme {
            text_muted: Color::Dim,
            ..light
        };
        let f = dim
            .check(&Palette::XTERM)
            .into_iter()
            .find(|f| (f.fg, f.bg) == ("text.muted", "bg.focus"))
            .expect("dim muted on a light fill fails");
        assert!(f.estimate);
        assert!((f.min - MIN_DIM_CONTRAST).abs() < 1e-9);
    }

    #[test]
    fn color_depth_comes_from_colorterm_and_term() {
        let depth = |colorterm: &str, term: &str| {
            ColorDepth::detect(|k| {
                let v = if k == "COLORTERM" { colorterm } else { term };
                (!v.is_empty()).then(|| v.to_owned())
            })
        };
        assert_eq!(depth("truecolor", "xterm"), ColorDepth::TrueColor);
        assert_eq!(depth("24bit", ""), ColorDepth::TrueColor);
        assert_eq!(depth("", "xterm-256color"), ColorDepth::Indexed256);
        assert_eq!(depth("", "tmux-256color"), ColorDepth::Indexed256);
        assert_eq!(depth("", "xterm-kitty"), ColorDepth::Indexed256);
        // 256 is the floor: a bare or odd TERM is still 256, never fewer.
        for term in ["linux", "xterm", "screen", "tmux", "vt100", "dumb"] {
            assert_eq!(depth("", term), ColorDepth::Indexed256, "{term}");
        }
        assert_eq!(
            depth("", ""),
            ColorDepth::Indexed256,
            "unknown: assume modern"
        );
    }

    #[test]
    fn hex_colors_become_the_nearest_slot_at_256_and_stay_at_truecolor() {
        // Claude's clay: the cube's #d7875f.
        assert_eq!(Rgb(0xd9, 0x77, 0x57).nearest_256(), 173);
        assert_eq!(Rgb(0, 0, 0).nearest_256(), 16);
        assert_eq!(Rgb(255, 255, 255).nearest_256(), 231);
        // Greys take the grey ramp where it is closer than the cube.
        assert_eq!(Rgb(0x80, 0x80, 0x80).nearest_256(), 244);
        assert_eq!(Rgb(0x1e, 0x1e, 0x2e).nearest_256(), 235);
        // Never one of the 16 ANSI slots, whose RGB the terminal decides.
        for (r, g, b) in [(1, 2, 3), (250, 10, 10), (10, 250, 10), (128, 0, 0)] {
            assert!(Rgb(r, g, b).nearest_256() >= 16, "{r} {g} {b}");
        }

        let hex = Color::Rgb(Rgb(0xd9, 0x77, 0x57));
        assert_eq!(hex.for_depth(ColorDepth::Indexed256), Color::Indexed(173));
        assert_eq!(hex.for_depth(ColorDepth::TrueColor), hex);
        for slot in [
            Color::Default,
            Color::Dim,
            Color::Inverse,
            Color::Ansi(3),
            Color::Indexed(136),
        ] {
            assert_eq!(slot.for_depth(ColorDepth::Indexed256), slot);
            assert_eq!(slot.for_depth(ColorDepth::TrueColor), slot);
        }

        let theme = Theme {
            accent: hex,
            bg_focus: Color::Rgb(Rgb(0x1e, 0x20, 0x30)),
            ..Theme::default()
        };
        let at256 = theme.clone().for_depth(ColorDepth::Indexed256);
        assert_eq!(at256.accent, Color::Indexed(173));
        assert!(matches!(at256.bg_focus, Color::Indexed(i) if i >= 16));
        assert!(at256.has_focus_fill());
        assert_eq!(at256.status_silent, Color::Indexed(136), "slots untouched");
        assert_eq!(at256.status_blocked, Color::Ansi(1), "ANSI untouched");
        assert_eq!(theme.clone().for_depth(ColorDepth::TrueColor), theme);
        assert_eq!(
            Theme::default().for_depth(ColorDepth::Indexed256),
            Theme::default()
        );
    }

    #[test]
    fn tmux_features_name_rgb_for_truecolor() {
        let d = ColorDepth::from_tmux_features;
        assert_eq!(d("256,RGB,bpaste,clipboard"), ColorDepth::TrueColor);
        assert_eq!(d("RGB"), ColorDepth::TrueColor);
        assert_eq!(d("256,bpaste"), ColorDepth::Indexed256);
        assert_eq!(d(""), ColorDepth::Indexed256);
        assert_eq!(d("RGBX,xRGB"), ColorDepth::Indexed256, "whole names only");
    }

    #[test]
    fn only_a_bare_screen_or_tmux_term_is_flagged() {
        let bare = ColorDepth::is_bare_multiplexer_term;
        assert!(bare("screen") && bare("tmux"));
        for t in [
            "tmux-256color",
            "screen-256color",
            "xterm",
            "xterm-256color",
            "",
        ] {
            assert!(!bare(t), "{t}");
        }
    }

    #[test]
    fn check_covers_indexed_status_colors() {
        assert_eq!(hard_findings(&Theme::default(), &Palette::XTERM), vec![]);
        // Slot 232 (near black) is unreadable on a dark background, and the lint
        // needs no palette entry for it.
        let theme = Theme {
            status_silent: Color::Indexed(233),
            ..Theme::default()
        };
        let findings: Vec<_> = theme
            .check(&Palette::XTERM)
            .into_iter()
            .filter(|f| f.fg == "status.silent")
            .collect();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].ratio < MIN_DIM_CONTRAST);
        // The dim yellow is 3.4:1 on white: short of the 4.5:1 a state's word needs, so
        // tde's default is a warning there (never a failure), until the preset moves it.
        let light = Palette {
            background: Rgb(0xff, 0xff, 0xff),
            foreground: Rgb(0x10, 0x10, 0x10),
            ..Palette::XTERM
        };
        let f = Theme::default().check(&light);
        assert!(
            f.iter().any(|f| f.fg == "status.silent" && f.advisory),
            "{f:?}"
        );
        assert!(hard_findings(&Theme::default(), &light).is_empty());
        // A pale yellow set by the user does not: that is a failure, not an advisory.
        let mine = Theme {
            status_silent: Color::Indexed(229),
            ..Theme::default()
        };
        let f = mine.check_with(&light, &["status.silent"]);
        assert!(
            f.iter().any(|f| f.fg == "status.silent" && !f.advisory),
            "{f:?}"
        );
    }

    #[test]
    fn warn_is_orange_apart_from_silent() {
        let theme = Theme::default();
        assert_eq!(theme.status_warn, Color::Indexed(208));
        assert_ne!(theme.status_warn, theme.status_silent);
        assert!(theme.tokens().iter().any(|(n, _)| *n == "status.warn"));
        // Setting one never moves the other.
        let config: ThemeConfig =
            serde_saphyr::from_str("status:\n  silent: color202\n").expect("parses");
        assert_eq!(Theme::from_config(&config).status_warn, Color::Indexed(208));
        let config: ThemeConfig =
            serde_saphyr::from_str("status:\n  warn: color202\n").expect("parses");
        let t = Theme::from_config(&config);
        assert_eq!(t.status_warn, Color::Indexed(202));
        assert_eq!(t.status_silent, DEFAULT_SILENT);
    }

    #[test]
    fn the_default_orange_warn_on_a_light_palette_is_a_warning_and_yours_is_a_failure() {
        let light = Palette {
            background: Rgb(0xff, 0xff, 0xff),
            foreground: Rgb(0x10, 0x10, 0x10),
            ..Palette::XTERM
        };
        let f = Theme::default().check(&light);
        let w = f.iter().find(|f| f.fg == "status.warn").expect("flagged");
        assert!(w.advisory, "tde's own default is a warning, not a failure");
        let mine = Theme {
            status_warn: Color::Indexed(209),
            ..Theme::default()
        };
        let f = mine.check_with(&light, &["status.warn"]);
        assert!(
            f.iter().any(|f| f.fg == "status.warn" && !f.advisory),
            "{f:?}"
        );
    }

    #[test]
    fn silent_reads_apart_from_blocked_error_and_done() {
        // The inverted palette squeezes the ANSI colors together; the dim yellow is a
        // fixed slot and stays clear of red and green. It may sit near working: the
        // same hue by design, told apart by glyph and word.
        for p in [Palette::XTERM, inverted()] {
            let near: Vec<_> = alike(Theme::default().similar(&p))
                .into_iter()
                .filter(|s| s.a == "status.silent" || s.b == "status.silent")
                .collect();
            assert_eq!(near, vec![], "{p:?}");
        }
    }

    fn hex(h: u32) -> Rgb {
        Rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
    }

    /// Catppuccin Latte, a light palette: `#eff1f5` behind its own ANSI colors.
    fn latte() -> Palette {
        let ansi = [
            0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
            0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
        ];
        Palette {
            ansi: ansi.map(hex),
            foreground: hex(0x4c4f69),
            background: hex(0xeff1f5),
        }
    }

    /// Catppuccin Mocha, the screenshots' dark palette: `#1e1e2e`.
    fn mocha() -> Palette {
        let ansi = [
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
            0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
        ];
        Palette {
            ansi: ansi.map(hex),
            foreground: hex(0xcdd6f4),
            background: hex(0x1e1e2e),
        }
    }

    fn finding<'a>(f: &'a [Finding], token: &str) -> &'a Finding {
        f.iter()
            .find(|f| f.fg == token)
            .unwrap_or_else(|| panic!("{token} not flagged: {f:?}"))
    }

    #[test]
    fn latte_names_the_state_tokens_that_do_not_read() {
        let f = Theme::on(Some(Background::Light)).check(&latte());
        for (token, ratio) in [
            ("status.done", 3.0),
            ("status.working", 2.3),
            ("accent", 2.3),
            ("status.warn", 2.1),
        ] {
            let found = finding(&f, token);
            assert!((found.ratio - ratio).abs() < 0.15, "{token}: {found:?}");
            assert_eq!(found.min, MIN_MUTED_CONTRAST);
            assert!(found.advisory, "tde's own default: a warning");
        }
        // Set, the same color fails.
        let set = Theme::on(Some(Background::Light)).check_with(&latte(), &["status.working"]);
        assert!(!finding(&set, "status.working").advisory);
    }

    #[test]
    fn the_xterm_stand_in_on_white_is_named_for_its_failures() {
        let f = Theme::on(Some(Background::Light)).check(&Palette::stand_in(Background::Light));
        assert!(
            (finding(&f, "status.working").ratio - 1.7).abs() < 0.1,
            "{f:?}"
        );
        assert!(
            (finding(&f, "status.done").ratio - 2.2).abs() < 0.1,
            "{f:?}"
        );
    }

    #[test]
    fn the_xterm_blue_border_on_black_is_flagged() {
        let f = Theme::default().check(&Palette::XTERM);
        let b = finding(&f, "border.focus");
        assert!((b.ratio - 2.2).abs() < 0.1, "{b:?}");
        assert_eq!(b.min, MIN_DIM_CONTRAST);
    }

    #[test]
    fn mocha_defaults_stay_clean() {
        let t = Theme::on(Some(Background::Dark));
        assert_eq!(t.check(&mocha()), vec![]);
    }

    #[test]
    fn a_default_valued_state_is_measured_too() {
        // `idle` is the body text: on a palette whose foreground is its background it
        // cannot be read, and the check says so under its own name.
        let flat = Palette {
            foreground: Rgb(0x80, 0x80, 0x80),
            background: Rgb(0x80, 0x80, 0x80),
            ..Palette::XTERM
        };
        let f = Theme::default().check(&flat);
        assert!(f.iter().any(|f| f.fg == "status.idle"), "{f:?}");
    }

    #[test]
    fn delta_e_is_perceptual() {
        let black = Rgb(0, 0, 0);
        let white = Rgb(255, 255, 255);
        assert!((black.delta_e(white) - 100.0).abs() < 0.5);
        assert_eq!(white.delta_e(white), 0.0);
        // The same 20-step RGB gap is a larger step in the dark than in the light.
        let dark = Rgb(10, 10, 10).delta_e(Rgb(30, 30, 30));
        let light = Rgb(220, 220, 220).delta_e(Rgb(240, 240, 240));
        assert!(dark > light, "{dark} {light}");
    }

    #[test]
    fn protan_and_deutan_close_done_and_working_on_mocha() {
        let t = Theme::on(Some(Background::Dark));
        let p = mocha();
        let near = |v: Vision| {
            t.similar(&p)
                .into_iter()
                .find(|s| s.vision == Some(v) && (s.a, s.b) == ("status.done", "status.working"))
        };
        let protan = near(Vision::Protan).expect("protan");
        let deutan = near(Vision::Deutan).expect("deutan");
        assert!((protan.distance - 2.9).abs() < 0.6, "{protan:?}");
        assert!((deutan.distance - 6.6).abs() < 0.6, "{deutan:?}");
        assert!(deutan.to_string().contains("deutan vision"));
        // Normal vision tells them apart.
        assert!(
            !alike(t.similar(&p))
                .iter()
                .any(|s| (s.a, s.b) == ("status.done", "status.working"))
        );
    }

    #[test]
    fn mark_and_working_are_the_same_yellow_by_default() {
        let w = alike(Theme::default().similar(&Palette::XTERM));
        assert!(
            w.iter().any(|s| (s.a, s.b) == ("mark", "status.working")),
            "{w:?}"
        );
        let moved = Theme {
            mark: Color::Ansi(6),
            ..Theme::default()
        };
        assert!(alike(moved.similar(&Palette::XTERM)).is_empty());
    }

    #[test]
    fn accent_and_border_focus_are_compared() {
        let same = Theme {
            accent: Color::Ansi(4),
            ..Theme::default()
        };
        let w = alike(same.similar(&Palette::XTERM));
        assert!(
            w.iter().any(|s| (s.a, s.b) == ("accent", "border.focus")),
            "{w:?}"
        );
    }

    #[test]
    fn an_icon_the_color_of_a_state_is_a_clash() {
        let t = Theme::default();
        let extra = [
            (
                "icons.programs.claude".to_owned(),
                Color::Rgb(Rgb(0xd9, 0x77, 0x57)),
            ),
            ("icons.kinds.project".to_owned(), Color::Ansi(3)),
        ];
        let clashes = t.icon_clashes(&Palette::XTERM, &extra);
        assert!(
            clashes
                .iter()
                .any(|c| (c.icon.as_str(), c.state) == ("icons.kinds.project", "status.working")),
            "{clashes:?}"
        );
        assert!(clashes[0].to_string().contains("nearly the same color"));
    }

    /// `--check` and `set_names` read the same list of tokens as `Theme::tokens`, in
    /// the same order, so a token added to one cannot be skipped by the other.
    #[test]
    fn the_token_lists_stay_in_step() {
        let theme: Vec<_> = Theme::default().tokens().iter().map(|(n, _)| *n).collect();
        let config: Vec<_> = ThemeConfig::default()
            .set_tokens()
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert_eq!(theme, config);
        // Every foreground token is measured: on a palette where nothing shows, each
        // one is flagged. The rest are fills or measured as pairs.
        let flat = Palette {
            ansi: [Rgb(0x80, 0x80, 0x80); 16],
            foreground: Rgb(0x80, 0x80, 0x80),
            background: Rgb(0x80, 0x80, 0x80),
        };
        let flagged: Vec<_> = Theme::default()
            .check(&flat)
            .into_iter()
            .map(|f| f.fg)
            .collect();
        for (name, _) in Theme::default().tokens() {
            let foreground =
                name.starts_with("status.") || ["accent", "border.focus", "mark"].contains(&name);
            if foreground {
                assert!(
                    flagged.contains(&name),
                    "{name} is not measured: {flagged:?}"
                );
            }
        }
    }

    fn config(yaml: &str) -> ThemeConfig {
        serde_saphyr::from_str(yaml).expect("parses")
    }

    #[test]
    fn the_preset_follows_the_table() {
        use Background::{Dark, Light};
        use ColorDepth::{Indexed256, TrueColor};
        let palette = |preset: &str, depth, bg| {
            Theme::resolve(&config(&format!("preset: {preset}\n")), bg, depth)
                .1
                .palette
        };
        // auto: tde's palette at truecolor with a background, the terminal's otherwise.
        assert_eq!(palette("auto", TrueColor, Some(Dark)), Some(Dark));
        assert_eq!(palette("auto", TrueColor, Some(Light)), Some(Light));
        assert_eq!(palette("auto", TrueColor, None), None);
        assert_eq!(palette("auto", Indexed256, Some(Dark)), None);
        assert_eq!(palette("auto", Indexed256, None), None);
        // tde: always; an unknown background is dark.
        assert_eq!(palette("tde", TrueColor, Some(Light)), Some(Light));
        assert_eq!(palette("tde", TrueColor, None), Some(Dark));
        assert_eq!(palette("tde", Indexed256, Some(Light)), Some(Light));
        // terminal: never.
        for depth in [TrueColor, Indexed256] {
            assert_eq!(palette("terminal", depth, Some(Dark)), None);
        }
        // The default is auto, and an unset config draws what `Theme::on` draws at 256.
        assert_eq!(ThemeConfig::default().preset, ThemePreset::Auto);
        let (t, used) = Theme::resolve(&ThemeConfig::default(), Some(Dark), Indexed256);
        assert_eq!(t, Theme::on(Some(Dark)));
        assert!(
            used.to_string().starts_with("terminal: 256 colors"),
            "{used}"
        );
    }

    #[test]
    fn a_token_you_set_wins_over_the_preset() {
        let c = config("accent: red\nstatus:\n  done: \"#112233\"\n");
        let (t, used) = Theme::resolve(&c, Some(Background::Dark), ColorDepth::TrueColor);
        assert_eq!(used.palette, Some(Background::Dark));
        assert_eq!(t.accent, Color::Ansi(1));
        assert_eq!(t.status_done.to_string(), "#112233");
        // The rest is the preset's.
        assert_eq!(
            t.status_working,
            Theme::tde(Background::Dark, ColorDepth::TrueColor).status_working
        );
    }

    #[test]
    fn the_preset_is_the_measured_palette() {
        let d = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let l = Theme::tde(Background::Light, ColorDepth::TrueColor);
        let hexes = |t: &Theme| -> Vec<String> {
            [
                t.text,
                t.text_muted,
                t.status_blocked,
                t.status_done,
                t.status_working,
                t.status_silent,
                t.status_warn,
                t.status_quiet,
                t.border_focus,
                t.accent,
                t.mark,
                t.syntax_keyword,
                t.syntax_string,
                t.syntax_number,
                t.syntax_type,
            ]
            .iter()
            .map(ToString::to_string)
            .collect()
        };
        assert_eq!(
            hexes(&d),
            [
                "#d4d4dc", "#9e9ea8", "#ff6b9a", "#2fd6b4", "#f4cf57", "#a89f78", "#ff8a3d",
                "#8a8a96", "#a8b4ff", "#d39cff", "#79d0ff", "#82aaff", "#a6da95", "#f5a97f",
                "#7dd3e4"
            ]
        );
        // Light: `done`, `silent` and `quiet` darkened a few percent so they read on
        // Latte (`#eff1f5`) as well as on white.
        assert_eq!(
            hexes(&l),
            [
                "#26262c", "#5c5c66", "#c8144f", "#007c67", "#8a6100", "#716a55", "#b54700",
                "#696972", "#4f55c9", "#8a3fc4", "#0b6fa4", "#2f5fd0", "#2b7a2b", "#a04a00",
                "#006f87"
            ]
        );
        assert_eq!(d.status_error, d.status_blocked);
        assert_eq!(d.syntax_function, d.accent);
        assert_eq!(d.syntax_comment, d.text_muted);
        // At truecolor the selected row is a tint and the focused section a faint
        // panel; the state colors stay on it (`Look::keeps_state_on_selected`).
        assert_eq!(d.bg_selected.to_string(), "#2e3250");
        assert_eq!(d.bg_focus.to_string(), "#25273a");
        assert_eq!(d.bg_attention.to_string(), "#3b2233");
        assert_eq!(l.bg_selected.to_string(), "#d5dcf6");
        assert_eq!(l.bg_focus.to_string(), "#f2f3f8");
        assert_eq!(l.bg_attention.to_string(), "#fbe3ea");
        assert_eq!(d.text_selected, Color::Default);
        // At 256 colors the fill is reverse video and there is no panel.
        let d256 = Theme::tde(Background::Dark, ColorDepth::Indexed256);
        assert_eq!(
            (d256.bg_selected, d256.bg_focus),
            (Color::Inverse, Color::Default)
        );
        // And no wash, with nothing drawn for it.
        assert_eq!(d256.bg_attention, Color::Default);
        assert!(!d256.has_attention_fill());
        assert!(d.has_attention_fill());
    }

    #[test]
    fn the_preset_reads_on_its_backgrounds() {
        let white = Palette::stand_in(Background::Light);
        for (bg, palette) in [
            (Background::Dark, mocha()),
            (Background::Light, white),
            (Background::Light, latte()),
        ] {
            let t = Theme::tde(bg, ColorDepth::TrueColor);
            assert_eq!(
                t.check(&palette),
                vec![],
                "{bg:?} on {:?}",
                palette.background
            );
        }
    }

    #[test]
    fn the_preset_keeps_the_states_apart_for_every_viewer() {
        for (bg, blocked_done) in [(Background::Dark, 5.6), (Background::Light, 6.0)] {
            let t = Theme::tde(bg, ColorDepth::TrueColor);
            let p = Palette::XTERM;
            let at = |v: Option<Vision>, x: Color, y: Color| {
                let f = |c: Color| {
                    let rgb = c.resolve(&p, Layer::Foreground);
                    v.map_or(rgb, |v| rgb.simulate(v))
                };
                f(x).delta_e(f(y))
            };
            for v in Vision::ALL {
                let dw = at(Some(v), t.status_done, t.status_working);
                assert!(dw >= SIMILAR_DELTA_E, "{bg:?} {v:?} done/working {dw}");
            }
            let bd = Vision::ALL
                .map(|v| at(Some(v), t.status_blocked, t.status_done))
                .into_iter()
                .fold(f64::MAX, f64::min);
            assert!(bd >= blocked_done - 0.1, "{bg:?} blocked/done {bd}");
            // `mark` is no longer `working`, and nothing is alike to normal vision.
            assert_ne!(t.mark, t.status_working);
            // Normal vision: only notes (the palette's own near pairs, by design).
            let loud: Vec<_> = alike(t.similar(&p))
                .into_iter()
                .filter(|s| !s.defaults)
                .collect();
            assert_eq!(loud, vec![], "{bg:?}");
        }
    }

    #[test]
    fn text_faint_is_fainter_than_muted_and_still_a_part_of_the_ui() {
        let rgb = |t: &Theme, c: Color| match c {
            Color::Rgb(r) => r,
            other => panic!("not an rgb: {other:?} in {t:?}"),
        };
        for (bg, want) in [
            (Background::Dark, 0x6c_6c_78),
            (Background::Light, 0x8a_8a_96),
        ] {
            let t = Theme::tde(bg, ColorDepth::TrueColor);
            let faint = rgb(&t, t.text_faint);
            assert_eq!(
                faint,
                Rgb((want >> 16) as u8, (want >> 8) as u8, want as u8)
            );
            let on = Palette::stand_in(bg).background;
            let (f, m) = (faint.contrast(on), rgb(&t, t.text_muted).contrast(on));
            // Decoration: under the 4.5:1 of words, over the 3:1 of a part of the UI.
            assert!(
                (MIN_DIM_CONTRAST..MIN_MUTED_CONTRAST).contains(&f),
                "{bg:?} {f}"
            );
            assert!(f < m, "{bg:?}: faint {f} is not under muted {m}");
        }
    }

    #[test]
    fn text_faint_is_the_muted_slot_where_tde_has_no_rgb() {
        // At 256 colors, and for the terminal's own palette.
        for bg in [Background::Dark, Background::Light] {
            let t = Theme::tde(bg, ColorDepth::Indexed256);
            assert_eq!(t.text_faint, t.text_muted);
            let on = Theme::on(Some(bg));
            assert_eq!(on.text_faint, on.text_muted);
        }
        assert_eq!(Theme::default().text_faint, Theme::default().text_muted);
    }

    #[test]
    fn a_muted_you_set_is_what_faint_follows_unless_you_set_faint_too() {
        let resolve = |yaml: &str| {
            Theme::resolve(&config(yaml), Some(Background::Dark), ColorDepth::TrueColor).0
        };
        let preset = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        assert_eq!(resolve("accent: red\n").text_faint, preset.text_faint);
        let t = resolve("text:\n  muted: default\n");
        assert_eq!(
            (t.text_muted, t.text_faint),
            (Color::Default, Color::Default)
        );
        let t = resolve("text:\n  muted: default\n  faint: \"#445566\"\n");
        assert_eq!(t.text_muted, Color::Default);
        assert_eq!(t.text_faint.to_string(), "#445566");
    }

    #[test]
    fn text_faint_is_measured_at_3_to_1_not_4_5() {
        let mut t = Theme::on(Some(Background::Dark));
        let palette = Palette::XTERM;
        let named = |t: &Theme| {
            t.check(&palette)
                .into_iter()
                .filter(|f| f.fg == "text.faint")
                .collect::<Vec<_>>()
        };
        // 3.3:1 on black would fail the bar for words, and passes the one for decoration.
        t.text_faint = Color::Rgb(Rgb(0x60, 0x60, 0x60));
        let ratio = Rgb(0x60, 0x60, 0x60).contrast(palette.background);
        assert!(
            (MIN_DIM_CONTRAST..MIN_MUTED_CONTRAST).contains(&ratio),
            "{ratio}"
        );
        assert_eq!(named(&t), vec![]);
        // Under 3:1 it is named, with the 3:1 bar.
        t.text_faint = Color::Rgb(Rgb(0x40, 0x40, 0x40));
        let f = named(&t);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!((f[0].min - MIN_DIM_CONTRAST).abs() < 1e-9);
        assert!(f[0].ratio < MIN_DIM_CONTRAST);
    }

    #[test]
    fn at_256_colors_the_preset_uses_its_fallback_slots() {
        let d = Theme::tde(Background::Dark, ColorDepth::Indexed256);
        let l = Theme::tde(Background::Light, ColorDepth::Indexed256);
        let slots = |t: &Theme| {
            [
                t.text,
                t.text_muted,
                t.status_blocked,
                t.status_done,
                t.status_working,
                t.accent,
                t.border_focus,
                t.mark,
            ]
            .map(|c| match c {
                Color::Indexed(i) => i,
                other => panic!("not a slot: {other:?}"),
            })
        };
        assert_eq!(slots(&d), [252, 247, 204, 43, 221, 183, 147, 117]);
        assert_eq!(slots(&l), [235, 240, 161, 29, 94, 98, 62, 25]);
        // No `#rrggbb` is left: the rest are their nearest slot.
        for (name, c) in d.tokens().into_iter().chain(l.tokens()) {
            assert!(!matches!(c, Color::Rgb(_)), "{name} is {c}");
        }
    }

    #[test]
    fn the_presets_own_near_pairs_are_notes_not_warnings() {
        // done and blocked are close for a deutan viewer by design (the glyph and the
        // word tell them apart): named, as a note.
        let t = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let w = t.similar_with(&Palette::XTERM, &[]);
        let pair = w
            .iter()
            .find(|s| {
                s.vision == Some(Vision::Deutan) && (s.a, s.b) == ("status.blocked", "status.done")
            })
            .expect("named");
        assert!(pair.defaults);
        // Set one of them and it is yours: a warning.
        let w = t.similar_with(&Palette::XTERM, &["status.done"]);
        assert!(
            w.iter()
                .any(|s| s.a == "status.blocked" && s.b == "status.done" && !s.defaults)
        );
    }

    #[test]
    fn the_tint_keeps_state_colors_readable_on_it() {
        // Dark: every state color is 4.5:1 on the tint (the story asks 4.6).
        let d = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let fill = d.bg_selected.resolve(&Palette::XTERM, Layer::Background);
        for (name, c) in [
            ("blocked", d.status_blocked),
            ("done", d.status_done),
            ("working", d.status_working),
            ("silent", d.status_silent),
            ("warn", d.status_warn),
            ("muted", d.text_muted),
            ("text", d.text),
        ] {
            let ratio = c.resolve(&Palette::XTERM, Layer::Foreground).contrast(fill);
            assert!(ratio >= 4.5, "{name} on the dark tint: {ratio:.2}");
        }
        // Light: the tint is visible, so the glyph colors are measured at 3:1.
        let l = Theme::tde(Background::Light, ColorDepth::TrueColor);
        let fill = l.bg_selected.resolve(&Palette::XTERM, Layer::Background);
        for (name, c) in [
            ("blocked", l.status_blocked),
            ("done", l.status_done),
            ("working", l.status_working),
            ("silent", l.status_silent),
            ("warn", l.status_warn),
        ] {
            let ratio = c.resolve(&Palette::XTERM, Layer::Foreground).contrast(fill);
            assert!(
                ratio >= MIN_DIM_CONTRAST,
                "{name} on the light tint: {ratio:.2}"
            );
        }
        // And `check` measures them, so a color you set that does not is a failure.
        let mut bad = d.clone();
        bad.status_working = Color::Rgb(Rgb(0x30, 0x30, 0x48));
        let hits = bad.check_with(&mocha(), &["status.working"]);
        assert!(
            hits.iter()
                .any(|f| (f.fg, f.bg) == ("status.working", "bg.selected")
                    && f.ratio < f.min
                    && !f.advisory),
            "{hits:?}"
        );
    }

    #[test]
    fn the_wash_keeps_text_and_what_needs_you_readable_on_it() {
        // Body text, muted text, the accent and blocked/error are 4.5:1 on the wash;
        // the other states, shown as a glyph or a word, hold the 3:1 of glyphs.
        for bg in [Background::Dark, Background::Light] {
            let t = Theme::tde(bg, ColorDepth::TrueColor);
            let fill = t.bg_attention.resolve(&Palette::XTERM, Layer::Background);
            let ratio = |c: Color| c.resolve(&Palette::XTERM, Layer::Foreground).contrast(fill);
            for (name, c) in [
                ("text", t.text),
                ("muted", t.text_muted),
                ("accent", t.accent),
                ("blocked", t.status_blocked),
                ("error", t.status_error),
            ] {
                assert!(
                    ratio(c) >= 4.5,
                    "{bg:?} {name} on the wash: {:.2}",
                    ratio(c)
                );
            }
            for (name, c) in [
                ("done", t.status_done),
                ("working", t.status_working),
                ("silent", t.status_silent),
                ("warn", t.status_warn),
            ] {
                assert!(
                    ratio(c) >= MIN_DIM_CONTRAST,
                    "{bg:?} {name} on the wash: {:.2}",
                    ratio(c)
                );
            }
            // The wash is close to the tint, as the panel is: the preset's own near
            // pair, a note, and the cursor's row still has its bar and bold.
            let sel = t.bg_selected.resolve(&Palette::XTERM, Layer::Background);
            assert!(fill.delta_e(sel) >= 5.0, "{bg:?}");
            let notes: Vec<_> = t
                .similar(&Palette::XTERM)
                .into_iter()
                .filter(|n| n.a == "bg.attention")
                .collect();
            assert!(notes.iter().all(|n| n.defaults), "{bg:?} {notes:?}");
        }
        // `--check` measures them: a wash a color you set cannot be read on fails,
        // and says which token it is.
        let mut bad = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        bad.status_blocked = Color::Rgb(Rgb(0x50, 0x28, 0x3c));
        let hits = bad.check_with(&mocha(), &["status.blocked"]);
        assert!(
            hits.iter()
                .any(|f| (f.fg, f.bg) == ("status.blocked", "bg.attention")
                    && f.ratio < f.min
                    && !f.advisory),
            "{hits:?}"
        );
        // No wash, no finding on it.
        bad.bg_attention = Color::Default;
        assert!(
            bad.check_with(&mocha(), &["status.blocked"])
                .iter()
                .all(|f| f.bg != "bg.attention")
        );
    }

    #[test]
    fn bg_attention_is_a_token_that_parses_and_is_listed() {
        assert_eq!(Theme::default().bg_attention, Color::Default);
        assert!(
            Theme::default()
                .tokens()
                .iter()
                .any(|(n, _)| *n == "bg.attention")
        );
        let config: ThemeConfig =
            serde_saphyr::from_str("bg:\n  attention: \"#3b2233\"\n").expect("parses");
        assert_eq!(config.set_names(), vec!["bg.attention"]);
        assert_eq!(
            Theme::from_config(&config).bg_attention,
            Color::Rgb(Rgb(0x3b, 0x22, 0x33))
        );
        // A user-set wash survives the preset, as every token does.
        let t = Theme::tde(Background::Dark, ColorDepth::TrueColor).with_config(&config);
        assert_eq!(t.bg_attention.to_string(), "#3b2233");
    }

    #[test]
    fn a_tint_set_as_rgb_says_what_a_256_color_terminal_draws() {
        // The slot is the nearest xterm one, and the shift is measured to it.
        let (slot, to) = Rgb(0x2e, 0x32, 0x50).quantized();
        assert_eq!(slot, Rgb(0x2e, 0x32, 0x50).nearest_256());
        assert_eq!(to, xterm_256(slot, &Palette::XTERM));
        let cfg: ThemeConfig =
            serde_saphyr::from_str("bg:\n  selected: \"#2e3250\"\n  attention: \"#3b2233\"\n  focus: color236\naccent: \"#d39cff\"\n")
                .expect("parses");
        // Only the tints set as RGB: not `focus` (a slot already), not `accent`.
        let tints = cfg.quantized_tints();
        let names: Vec<_> = tints.iter().map(|t| t.token).collect();
        assert_eq!(names, ["bg.selected", "bg.attention"]);
        for t in &tints {
            assert_eq!(t.to, xterm_256(t.slot, &Palette::XTERM));
            assert!((t.shift - t.from.delta_e(t.to)).abs() < f64::EPSILON);
            let said = t.to_string();
            assert!(
                said.contains(&format!("color{}", t.slot)) && said.contains("256 colors"),
                "{said}"
            );
        }
        assert!(ThemeConfig::default().quantized_tints().is_empty());
        // The preset at truecolor lists its RGB tokens with their slots; at 256 none.
        let tc = Theme::tde(Background::Dark, ColorDepth::TrueColor);
        let at = tc.rgb_at_256();
        assert!(at.iter().any(|(n, rgb, slot)| *n == "bg.selected"
            && *rgb == Rgb(0x2e, 0x32, 0x50)
            && *slot == rgb.nearest_256()));
        assert!(
            Theme::tde(Background::Dark, ColorDepth::Indexed256)
                .rgb_at_256()
                .is_empty()
        );
    }
}
