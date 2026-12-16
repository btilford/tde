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
    /// Whether it takes focus. Off, for an action opened on its own
    /// ([`tde_core::custom_actions::Prepared::focus`]): a tmux split with `-d` and
    /// a tmux window in place of a popup (a popup always takes the client), a Rex
    /// block with `focus: false`. zellij has no way to open a pane
    /// unfocused, and refuses one.
    pub focus: bool,
}

impl Default for Float {
    /// Nothing to run yet, taking focus as every surface tde opens does: what a
    /// literal fills in with `..Float::default()`.
    fn default() -> Self {
        Self {
            title: String::new(),
            command: Vec::new(),
            cwd: None,
            cols: None,
            focus: true,
        }
    }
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

/// `text` safe to give tmux where it expands formats (`-c`, `-d`): `#` becomes
/// `##`.
pub fn tmux_literal(text: &str) -> String {
    text.replace('#', "##")
}

/// `argv` as tmux's trailing arguments (`new-session`, `new-window`,
/// `display-popup`), so tmux execs the program with no shell: the user's default
/// shell may not be POSIX (fish). tmux hands a *single* trailing argument to
/// `default-shell -c`, so a one-word command goes through `env`, which execs it.
/// An empty argv is no arguments: tmux starts the default shell.
pub fn tmux_argv(argv: &[String]) -> Vec<String> {
    match argv {
        [one] => vec!["env".to_owned(), one.clone()],
        _ => argv.to_vec(),
    }
}

/// The arguments of `tmux display-popup` for `f`, sized by `f.cols`, the width of
/// the client that shows it. `pane` is the pane tde runs in, when known, so the popup
/// opens over that pane's client.
pub fn tmux_popup(f: &Float, pane: Option<&str>) -> Vec<String> {
    if !f.focus {
        return tmux_window(f, pane);
    }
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
        // tmux expands formats in the directory.
        a.extend(["-d".to_owned(), tmux_literal(c)]);
    }
    // Trailing arguments are the program and its arguments: tmux runs them
    // directly, with no shell (the user's default shell may not be POSIX).
    a.extend(tmux_argv(&f.command));
    a
}

/// The arguments of `tmux split-window` for `f`: beside `pane` (the pane tde runs
/// in, when known), on its right, focused, closing with its command.
pub fn tmux_split(f: &Float, pane: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["split-window", "-h"].map(str::to_owned).into();
    if !f.focus {
        a.push("-d".to_owned());
    }
    if let Some(p) = pane {
        a.extend(["-t".to_owned(), p.to_owned()]);
    }
    if let Some(c) = &f.cwd {
        // tmux expands formats in the directory.
        a.extend(["-c".to_owned(), tmux_literal(c)]);
    }
    a.extend(tmux_argv(&f.command));
    a
}

/// The arguments of `tmux new-window` for `f` in the background (`-d`): what a
/// popup that must not take focus opens as, after the window of `pane` (`-a`).
pub fn tmux_window(f: &Float, pane: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["new-window", "-d"].map(str::to_owned).into();
    if let Some(p) = pane {
        a.extend(["-a".to_owned(), "-t".to_owned(), p.to_owned()]);
    }
    a.extend(["-n".to_owned(), f.title.clone()]);
    if let Some(c) = &f.cwd {
        a.extend(["-c".to_owned(), tmux_literal(c)]);
    }
    a.extend(tmux_argv(&f.command));
    a
}

/// The arguments of `zellij action new-pane` for `f` as a tiled pane to the right.
pub fn zellij_split(f: &Float) -> Vec<String> {
    let mut a: Vec<String> = [
        "action",
        "new-pane",
        "--direction",
        "right",
        "--close-on-exit",
        "--name",
    ]
    .map(str::to_owned)
    .into();
    a.push(f.title.clone());
    if let Some(c) = &f.cwd {
        a.extend(["--cwd".to_owned(), c.clone()]);
    }
    a.push("--".to_owned());
    a.extend(f.command.iter().cloned());
    a
}

/// The arguments of Rex's `session.new_split` for `f`, as JSON: a terminal block
/// that runs the command, after `anchor` (the focused block), half its width.
pub fn rex_split(f: &Float, session: &str, anchor: &str) -> String {
    let mut options = json!({ "command": f.command });
    if let Some(c) = &f.cwd {
        options["cwd"] = json!(c);
    }
    json!({
        "session_id": session,
        "anchor_id": anchor,
        "direction": "horizontal",
        "side": "after",
        "ratio": 0.5,
        "focus": f.focus,
        "layout": { "block": {
            "flavor": "com.superlogical.terminal.shell",
            "label": f.title,
            "options": options,
        }},
    })
    .to_string()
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
        "focus": f.focus,
        "layout": { "block": {
            "flavor": "com.superlogical.terminal.shell",
            "label": f.title,
            "options": options,
        }},
    })
    .to_string()
}

/// The focused block of a Rex session's active window, from `session.view`.
pub fn rex_focused_block(view: &serde_json::Value) -> Option<String> {
    let active = view.get("active_window_id")?.as_str()?;
    let window = view
        .get("windows")?
        .as_array()?
        .iter()
        .find(|w| w.get("window_id").and_then(|i| i.as_str()) == Some(active))?;
    window.get("focused_block_id")?.as_str().map(str::to_owned)
}

/// The fraction of the window's width a block's tiled rectangle takes, from
/// `session.view`.
fn rex_block_fraction(node: &serde_json::Value, block: &str) -> Option<f64> {
    if node.get("block_id").and_then(|b| b.as_str()) == Some(block)
        && let Some(w) = node.get("rect")?.get(2)?.as_f64()
    {
        return Some(w);
    }
    match node {
        serde_json::Value::Object(m) => m.values().find_map(|v| rex_block_fraction(v, block)),
        serde_json::Value::Array(a) => a.iter().find_map(|v| rex_block_fraction(v, block)),
        _ => None,
    }
}

/// The window's width in columns: the block's columns divided by the fraction of
/// the window it takes.
pub fn rex_window_cols(view: &serde_json::Value, block: &str, block_cols: u64) -> Option<u16> {
    let layers = view.get("windows")?.as_array()?.iter().find_map(|w| {
        w.get("layers")?
            .as_array()?
            .iter()
            .find_map(|l| rex_block_fraction(l.get("layout")?, block))
    })?;
    if layers <= 0.0 {
        return None;
    }
    // Rounded: block sizes are whole columns, so the quotient is near a whole number.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cols = (block_cols as f64 / layers).round() as u64;
    u16::try_from(cols).ok()
}

/// The window's width from zellij's `list-panes --json`: the right edge of the
/// tiled panes of the focused tab.
pub fn zellij_window_cols(panes: &serde_json::Value) -> Option<u16> {
    let list = panes
        .as_array()
        .or_else(|| panes.get("panes")?.as_array())?;
    let tab = list
        .iter()
        .find(|p| p.get("is_focused").and_then(|f| f.as_bool()) == Some(true))?
        .get("tab_position")?
        .as_u64()?;
    let right = list
        .iter()
        .filter(|p| {
            p.get("tab_position").and_then(|t| t.as_u64()) == Some(tab)
                && p.get("is_floating").and_then(|f| f.as_bool()) != Some(true)
        })
        .filter_map(|p| Some(p.get("pane_x")?.as_u64()? + p.get("pane_columns")?.as_u64()?))
        .max()?;
    u16::try_from(right).ok()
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
            ..Float::default()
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
    fn splits_pass_the_command_as_arguments_and_the_directory_literally() {
        let mut f = float(Some(120));
        f.command = ["sh", "-c", "tuicr '$(x); #{pane_id}'"]
            .map(str::to_owned)
            .into();
        f.cwd = Some("/p/a#{b}".to_owned());
        let t = tmux_split(&f, Some("%3"));
        assert_eq!(
            t,
            [
                "split-window",
                "-h",
                "-t",
                "%3",
                "-c",
                "/p/a##{b}",
                "sh",
                "-c",
                "tuicr '$(x); #{pane_id}'"
            ]
        );
        let z = zellij_split(&f);
        let at = z.iter().position(|w| w == "--").expect("--");
        assert_eq!(z[at + 1..], f.command[..]);
        assert!(z.windows(2).any(|w| w == ["--cwd", "/p/a#{b}"]), "{z:?}");
        assert!(!z.contains(&"--floating".to_owned()));
        let r: serde_json::Value =
            serde_json::from_str(&rex_split(&f, "session:1", "block:2")).expect("json");
        assert_eq!(r["anchor_id"], "block:2");
        assert_eq!(
            r["layout"]["block"]["options"]["command"],
            serde_json::json!(f.command)
        );
    }

    #[test]
    fn a_hash_in_the_directory_is_not_a_format() {
        assert_eq!(tmux_literal("/p/a#{session_name}"), "/p/a##{session_name}");
        let mut f = float(Some(120));
        f.cwd = Some("/p/a#{session_name}".to_owned());
        let a = tmux_popup(&f, None);
        assert!(a.contains(&"/p/a##{session_name}".to_owned()), "{a:?}");
    }

    #[test]
    fn the_command_reaches_tmux_as_separate_arguments_whatever_is_in_it() {
        let mut f = float(Some(120));
        f.command = ["tde", "--config", r"/p/we\ird 'q' $HOME/c.yaml", "portal"]
            .map(str::to_owned)
            .into();
        let a = tmux_popup(&f, None);
        let at = a.iter().position(|w| w == "tde").expect("program");
        assert_eq!(a[at..], f.command[..], "no quoting, no joining");
    }

    #[test]
    fn tmux_gets_a_popup_that_closes_with_its_command() {
        let a = tmux_popup(&float(Some(120)), Some("%3"));
        assert_eq!(
            a.join(" "),
            "display-popup -E -t %3 -w 80% -h 70% -T tde · portal -d /path/to/project \
             tde portal --view my view"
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

    #[test]
    fn rex_window_width_is_the_block_width_over_its_share_of_the_window() {
        let view = json!({
            "active_window_id": "window:1",
            "windows": [{
                "window_id": "window:1",
                "focused_block_id": "block:b",
                "layers": [{"kind": "tiled", "layout": {"split": {
                    "before": {"rect": [0.0, 0.0, 0.5, 1.0], "block_id": "block:a"},
                    "after": {"rect": [0.5, 0.0, 0.5, 1.0], "block_id": "block:b"}}}}]
            }]
        });
        assert_eq!(rex_focused_block(&view).as_deref(), Some("block:b"));
        assert_eq!(rex_window_cols(&view, "block:b", 40), Some(80));
        assert_eq!(rex_window_cols(&view, "block:zz", 40), None);
    }

    #[test]
    fn zellij_window_width_is_the_right_edge_of_the_focused_tabs_tiled_panes() {
        let panes = json!([
            {"tab_position": 0, "is_focused": false, "pane_x": 0, "pane_columns": 200},
            {"tab_position": 1, "is_focused": true, "pane_x": 0, "pane_columns": 40},
            {"tab_position": 1, "is_focused": false, "pane_x": 40, "pane_columns": 40},
            {"tab_position": 1, "is_floating": true, "pane_x": 10, "pane_columns": 500}
        ]);
        assert_eq!(zellij_window_cols(&panes), Some(80));
        assert_eq!(zellij_window_cols(&json!([])), None);
    }

    #[test]
    fn a_layer_or_split_without_focus_leaves_focus_where_it_is() {
        let f = Float {
            focus: false,
            ..float(Some(120))
        };
        for json in [rex_layer(&f, "s1"), rex_split(&f, "s1", "b1")] {
            let v: serde_json::Value = serde_json::from_str(&json).expect("json");
            assert_eq!(v["focus"], false, "{json}");
        }
        let split = tmux_split(&f, Some("%3"));
        assert_eq!(split[..3], ["split-window", "-h", "-d"]);
        let window = tmux_popup(&f, Some("%3"));
        assert_eq!(window[..5], ["new-window", "-d", "-a", "-t", "%3"]);
    }
}
