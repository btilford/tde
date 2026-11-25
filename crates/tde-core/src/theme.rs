//! Semantic color tokens (decisions 14 and 39).
//!
//! Surfaces never name a color. They ask for a token (`status.blocked`,
//! `border.focus`, `accent`, `text.muted`, `bg.selected`) and the [`Theme`] answers.
//! The default theme uses only the terminal's 16 ANSI colors, so it follows whatever
//! palette Ghostty, Rex or wallust set. A [`Palette`] says what RGB those 16 colors
//! are, which is what the contrast lint ([`Theme::check`]) needs.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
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

/// The minimum contrast of a `dim` token on the terminal background (decision 39,
/// amended): 3:1, the WCAG floor for large text and UI parts. Dim halves the
/// foreground's contrast by definition, so it is below [`MIN_MUTED_CONTRAST`]. On
/// `bg.selected` a dim token is drawn at full foreground instead (see
/// [`Theme::check`]), so it is held to [`MIN_MUTED_CONTRAST`] there.
pub const MIN_DIM_CONTRAST: f64 = 3.0;

/// Two tokens that must differ but resolve to colors closer than this (Euclidean
/// distance in RGB, out of about 441) draw a warning.
pub const SIMILAR_DISTANCE: f64 = 48.0;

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
/// (`black` ... `bright-white`), or a quoted `"#rrggbb"`. The quotes
/// matter: unquoted, YAML reads `#` as the start of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// The terminal's default foreground or background, depending on where it is used.
    Default,
    /// The terminal's default foreground drawn dim (SGR 2). It needs no palette slot,
    /// so it stays readable on a palette that shifts ANSI 7 and 8. As a background it
    /// is the default background.
    Dim,
    /// One of the 16 ANSI colors, by index (0 to 15).
    Ansi(u8),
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
            Self::Ansi(i) => palette.ansi[usize::from(i & 0x0f)],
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
            Self::Ansi(i) => f.write_str(ANSI_NAMES[usize::from(i & 0x0f)]),
            Self::Rgb(rgb) => rgb.fmt(f),
            Self::Inverse => f.write_str("inverse"),
        }
    }
}

/// A color string that is not `default`, an ANSI name or `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid color `{0}`: expected `default`, `dim`, `inverse`, an ANSI name such as `bright-black`, or \"#rrggbb\""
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
        let mut names = vec!["default", "dim", "inverse"];
        names.extend(ANSI_NAMES);
        json_schema!({
            "description": "`default`, `dim` (default foreground, dim), `inverse` (for `bg.selected`: reverse video), one of the 16 ANSI color names, or a quoted \"#rrggbb\".",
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
    /// `selection`: the `●` that marks a row in the selection. Separate from `accent`
    /// so the mark does not depend on telling two palette colors apart.
    pub selection: Color,
    /// `mark`: a bookmark's mark letter, in the bookmarks pane and on bookmarked
    /// rows (decision 31). Yellow by default.
    pub mark: Color,
    /// `text.muted`
    pub text_muted: Color,
    /// `bg.selected`: the selected row.
    pub bg_selected: Color,
    /// `text.selected`: every text on the selected row's fill (and the active mode
    /// tab). Muted and status colors give way to it there, since a palette color on
    /// a palette-colored fill is the worst case for legibility; the state glyph
    /// still tells states apart. The default foreground by default.
    pub text_selected: Color,
}

impl Default for Theme {
    /// The 16-ANSI-color default.
    ///
    /// `bg.selected` is `inverse`, reverse video: the fill is the terminal's
    /// foreground and `text.selected` (`default`) draws on it in the terminal's
    /// background. That pair is the palette's own main contrast, so it reads in any
    /// palette. A palette color as the fill cannot: the default foreground vanished
    /// on a pastel blue, the background on xterm's dark one. ANSI 0 is never the
    /// fill either: it is the terminal background in most palettes. `text.muted` and
    /// `status.quiet` are the default foreground, dim: a palette may set ANSI 7 and 8
    /// anywhere (some invert them), but the foreground is always readable. `selection`
    /// is the foreground, bold. `status.idle` follows the foreground so its glyph does
    /// not vanish into the fill. Status colors follow decision 50: blocked
    /// and error share red and differ by glyph, working is yellow, done is green.
    fn default() -> Self {
        Self {
            status_blocked: Color::Ansi(1),
            status_done: Color::Ansi(2),
            status_working: Color::Ansi(3),
            status_idle: Color::Default,
            status_error: Color::Ansi(1),
            status_quiet: Color::Dim,
            border_focus: Color::Ansi(4),
            accent: Color::Ansi(5),
            selection: Color::Default,
            mark: Color::Ansi(3),
            text_muted: Color::Dim,
            bg_selected: Color::Inverse,
            text_selected: Color::Default,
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
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} on {} is {:.2}:1, needs at least {:.1}:1",
            self.fg, self.bg, self.ratio, self.min
        )?;
        if self.estimate {
            f.write_str(" (dim, estimated)")?;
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
            State::Idle => self.status_idle,
            State::Error => self.status_error,
            State::Quiet => self.status_quiet,
        }
    }

    /// Every token with its color, in display order.
    pub fn tokens(&self) -> [(&'static str, Color); 13] {
        [
            ("status.blocked", self.status_blocked),
            ("status.done", self.status_done),
            ("status.working", self.status_working),
            ("status.idle", self.status_idle),
            ("status.error", self.status_error),
            ("status.quiet", self.status_quiet),
            ("border.focus", self.border_focus),
            ("accent", self.accent),
            ("selection", self.selection),
            ("mark", self.mark),
            ("text.muted", self.text_muted),
            ("bg.selected", self.bg_selected),
            ("text.selected", self.text_selected),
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
        set(&mut t.selection, config.selection);
        set(&mut t.mark, config.mark);
        set(&mut t.text_muted, config.text.muted);
        set(&mut t.bg_selected, config.bg.selected);
        set(&mut t.text_selected, config.text.selected);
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
    pub fn check(&self, palette: &Palette) -> Vec<Finding> {
        let selected = self.bg_selected.resolve(palette, Layer::Background);
        let mut out = Vec::new();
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
            });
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
        });
        out.push(Finding {
            fg: "bg.selected",
            bg: "terminal background",
            ratio: selected.contrast(palette.background),
            min: MIN_SELECTED_FILL_CONTRAST,
            estimate: false,
        });
        out.retain(|f| f.ratio < f.min);
        out
    }

    /// Token pairs that must be told apart but resolve, under `palette`, to colors
    /// closer than [`SIMILAR_DISTANCE`]: `selection` against `accent`, and the status
    /// colors against each other. `blocked` and `error` share a color on purpose
    /// (decision 50: they differ by glyph) and are not compared.
    pub fn similar(&self, palette: &Palette) -> Vec<Similar> {
        let fg = |c: Color| c.resolve(palette, Layer::Foreground);
        let mut pairs: Vec<(&'static str, Color, &'static str, Color)> =
            vec![("selection", self.selection, "accent", self.accent)];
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
        pairs
            .into_iter()
            .filter_map(|(a, ca, b, cb)| {
                let distance = fg(ca).distance(fg(cb));
                (distance < SIMILAR_DISTANCE).then_some(Similar { a, b, distance })
            })
            .collect()
    }
}

/// Two tokens that resolve to nearly the same color: a warning, not a failure.
#[derive(Debug, Clone, PartialEq)]
pub struct Similar {
    /// One token.
    pub a: &'static str,
    /// The other.
    pub b: &'static str,
    /// Their distance in RGB.
    pub distance: f64,
}

impl fmt::Display for Similar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} and {} are nearly the same color (distance {:.0}, needs at least {:.0})",
            self.a, self.b, self.distance, SIMILAR_DISTANCE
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
    /// Quiet or cached. Default `dim`.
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
    /// Secondary text. Default `dim`: the default foreground, dim (full foreground on
    /// the selected row's fill).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<Color>,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_uses_only_terminal_colors() {
        for (token, color) in Theme::default().tokens() {
            assert!(
                matches!(
                    color,
                    Color::Default | Color::Dim | Color::Inverse | Color::Ansi(0..16)
                ),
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

    #[test]
    fn default_theme_passes_check_under_xterm() {
        assert_eq!(Theme::default().check(&Palette::XTERM), vec![]);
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
            assert_eq!(Theme::default().check(&p), vec![], "{p:?}");
        }
        // The old blue fill with the default foreground: fine on xterm, gone on a
        // pastel blue (the 2026-11-21 screenshots).
        let blue = Theme {
            bg_selected: Color::Ansi(4),
            ..Theme::default()
        };
        assert!(blue.check(&Palette::XTERM).is_empty());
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
        assert_eq!(Theme::default().check(&inverted()), vec![]);
        assert_eq!(Theme::default().check(&Palette::XTERM), vec![]);
    }

    #[test]
    fn muted_and_quiet_default_to_dim() {
        let t = Theme::default();
        assert_eq!(t.text_muted, Color::Dim);
        assert_eq!(t.status_quiet, Color::Dim);
        assert_eq!(t.selection, Color::Default);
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
                selected: None,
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
        let findings = Theme::default().check(&p);
        let muted = findings
            .iter()
            .find(|f| f.fg == "text.muted" && f.bg == "terminal background")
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

    #[test]
    fn similar_colors_warn_naming_both_tokens() {
        let warnings = Theme::default().similar(&inverted());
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
        let w = theme.similar(&Palette::XTERM);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].to_string().contains("selection and accent"));
        assert_eq!(Theme::default().similar(&Palette::XTERM), vec![]);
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
}
