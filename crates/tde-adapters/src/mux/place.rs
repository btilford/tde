//! Placing a surface in a multiplexer's floating layer (decisions 2, 27 and 41):
//! tmux `display-popup -E`, a Rex floating layer, a zellij floating pane. Centered at
//! about 80% x 70%, and the whole window when it is narrower than 60 columns.
//!
//! The builders here are pure: they turn a [`Float`] into the arguments or JSON each
//! multiplexer takes, and the adapters run them through their [`Runner`](crate::Runner).

use serde_json::json;

/// A window narrower than this many columns gets the surface at full size.
pub const NARROW_BELOW: u16 = 60;

/// What to open in a floating layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Float {
    /// The title the layer shows, for example `tde · portal`.
    pub title: String,
    /// The program and its arguments. Never read by a shell as one string: each
    /// adapter passes it on in the form its multiplexer takes.
    pub command: Vec<String>,
    /// The directory to start in.
    pub cwd: Option<String>,
    /// The window's width in columns, when known. Below [`NARROW_BELOW`] the layer
    /// fills the window.
    pub cols: Option<u16>,
}

/// A layer's size and position, as percentages of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    /// Width.
    pub w: u8,
    /// Height.
    pub h: u8,
}

impl Size {
    /// The size for a window `cols` columns wide: 80% x 70%, or the full window
    /// below [`NARROW_BELOW`]. An unknown width gets the usual size.
    pub fn for_cols(cols: Option<u16>) -> Self {
        if cols.is_some_and(|c| c < NARROW_BELOW) {
            Self { w: 100, h: 100 }
        } else {
            Self { w: 80, h: 70 }
        }
    }

    /// The left edge when centered.
    pub const fn x(self) -> u8 {
        (100 - self.w) / 2
    }

    /// The top edge when centered.
    pub const fn y(self) -> u8 {
        (100 - self.h) / 2
    }
}

/// `arg` as one shell word: itself when it is plain, else in single quotes.
pub fn shell_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@%+,".contains(&b));
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// The arguments of `tmux display-popup` for `f`, sized by `f.cols`, the width of
/// the client that shows it. `pane` is the pane tde runs in, when known, so the popup
/// opens over that pane's client.
pub fn tmux_popup(f: &Float, pane: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["display-popup", "-E"].map(str::to_owned).into();
    if let Some(p) = pane {
        a.extend(["-t".to_owned(), p.to_owned()]);
    }
    // tmux does not expand formats in `-w` and `-h`, so the size is chosen here.
    let s = Size::for_cols(f.cols);
    a.extend(["-w".to_owned(), format!("{}%", s.w)]);
    a.extend(["-h".to_owned(), format!("{}%", s.h)]);
    a.extend(["-T".to_owned(), f.title.clone()]);
    if let Some(c) = &f.cwd {
        a.extend(["-d".to_owned(), c.clone()]);
    }
    // tmux runs the last argument through `sh -c`.
    a.push(
        f.command
            .iter()
            .map(|w| shell_quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    );
    a
}

/// The arguments of `zellij action new-pane` for `f`.
pub fn zellij_pane(f: &Float) -> Vec<String> {
    let s = Size::for_cols(f.cols);
    let mut a: Vec<String> = ["action", "new-pane", "--floating", "--close-on-exit"]
        .map(str::to_owned)
        .into();
    for (flag, v) in [
        ("--name", f.title.clone()),
        ("--width", format!("{}%", s.w)),
        ("--height", format!("{}%", s.h)),
        ("--x", format!("{}%", s.x())),
        ("--y", format!("{}%", s.y())),
    ] {
        a.extend([flag.to_owned(), v]);
    }
    if let Some(c) = &f.cwd {
        a.extend(["--cwd".to_owned(), c.clone()]);
    }
    a.push("--".to_owned());
    a.extend(f.command.iter().cloned());
    a
}

/// The arguments of Rex's `session.new_layer` for `f`, as JSON. The block is a
/// terminal that runs the command and closes with it.
pub fn rex_layer(f: &Float, session: &str) -> String {
    let s = Size::for_cols(f.cols);
    let frac = |v: u8| f64::from(v) / 100.0;
    let mut options = json!({ "command": f.command });
    if let Some(c) = &f.cwd {
        options["cwd"] = json!(c);
    }
    json!({
        "session_id": session,
        "bounds": [frac(s.x()), frac(s.y()), frac(s.w), frac(s.h)],
        "focus": true,
        "layout": { "block": {
            "flavor": "com.superlogical.terminal.shell",
            "label": f.title,
            "options": options,
        }},
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(cols: Option<u16>) -> Float {
        Float {
            title: "tde · portal".to_owned(),
            command: ["tde", "portal", "--view", "my view"]
                .map(str::to_owned)
                .into(),
            cwd: Some("/path/to/project".to_owned()),
            cols,
        }
    }

    #[test]
    fn the_layer_is_80_by_70_and_the_whole_window_below_60_columns() {
        assert_eq!(Size::for_cols(Some(120)), Size { w: 80, h: 70 });
        assert_eq!(Size::for_cols(None), Size { w: 80, h: 70 });
        assert_eq!(Size::for_cols(Some(60)), Size { w: 80, h: 70 });
        assert_eq!(Size::for_cols(Some(59)), Size { w: 100, h: 100 });
        let s = Size::for_cols(Some(120));
        assert_eq!((s.x(), s.y()), (10, 15));
    }

    #[test]
    fn shell_words_are_quoted_only_when_they_need_it() {
        assert_eq!(shell_quote("--view"), "--view");
        assert_eq!(shell_quote("my view"), "'my view'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn tmux_gets_a_popup_that_closes_with_its_command() {
        let a = tmux_popup(&float(Some(120)), Some("%3"));
        assert_eq!(
            a.join(" "),
            "display-popup -E -t %3 -w 80% -h 70% -T tde · portal -d /path/to/project \
             tde portal --view 'my view'"
        );
        let narrow = tmux_popup(&float(Some(40)), None);
        assert!(narrow.join(" ").contains("-w 100% -h 100%"), "{narrow:?}");
    }

    #[test]
    fn zellij_gets_a_floating_pane_centered_at_80_by_70() {
        let a = zellij_pane(&float(Some(120)));
        assert_eq!(
            a.join(" "),
            "action new-pane --floating --close-on-exit --name tde · portal --width 80% \
             --height 70% --x 10% --y 15% --cwd /path/to/project -- tde portal --view my view"
        );
        let narrow = zellij_pane(&float(Some(30)));
        assert!(
            narrow
                .join(" ")
                .contains("--width 100% --height 100% --x 0% --y 0%"),
            "{narrow:?}"
        );
    }

    #[test]
    fn rex_gets_a_floating_layer_with_fractional_bounds() {
        let v: serde_json::Value =
            serde_json::from_str(&rex_layer(&float(Some(120)), "session:01")).expect("json");
        assert_eq!(v["session_id"], "session:01");
        assert_eq!(v["bounds"], json!([0.1, 0.15, 0.8, 0.7]));
        let block = &v["layout"]["block"];
        assert_eq!(block["label"], "tde · portal");
        assert_eq!(
            block["options"]["command"],
            json!(["tde", "portal", "--view", "my view"])
        );
        assert_eq!(block["options"]["cwd"], "/path/to/project");
        let narrow: serde_json::Value =
            serde_json::from_str(&rex_layer(&float(Some(59)), "s")).expect("json");
        assert_eq!(narrow["bounds"], json!([0.0, 0.0, 1.0, 1.0]));
    }
}
