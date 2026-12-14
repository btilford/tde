//! `tde observe`'s state and keys (decision P7, board SurfObserve).
//!
//! A picker over the sources of one target: what the adapters found on the host and
//! the config's own `observe.sources`. It shows the command the selected source
//! opens and hands it to the caller to open, copy or edit first. It runs nothing
//! itself and keeps nothing (principle 7). [`crate::observe_view`] draws it.
//!
//! Keys:
//!
//! | Where | Keys |
//! |---|---|
//! | normal | `j` `k` move, `⏎` open in a pane beside, `t` in a new tab, `y` copy, `e` edit first, `/` search, `?` where sources come from, `C-r` look again, `Esc` `q` close |
//! | search | type to filter, `⏎` or `Esc` back to normal, `C-u` clear |
//! | edit | type, `←` `→` `Home` `End` move, `⏎` open beside, `C-t` open in a new tab, `Esc` drop the edit |

use tde_core::SignalKind;
use tde_core::observe::{Found, Source};
use unicode_width::UnicodeWidthChar as _;

use crate::keys::Key;

/// Where an opened command goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A new pane beside this one.
    Beside,
    /// A new tab (a tmux window, a Rex tab).
    Tab,
}

/// What a key asks the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Open this command line.
    Open(Place, String),
    /// Copy this command line.
    Copy(String),
    /// Look for sources again.
    Retry,
}

/// Where the host stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// The probe is running.
    Looking,
    /// The host answered: the adapters that had something, and what failed on the
    /// way (`docker: permission denied`).
    Up {
        /// The adapters that answered, by name.
        adapters: Vec<&'static str>,
        /// One line for each adapter that could not answer.
        problems: Vec<String>,
    },
    /// The host could not be reached: why.
    Down(String),
}

/// Which line has the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// The source list.
    Normal,
    /// The search line.
    Search,
    /// The command, being edited: the text and the cursor, a char index.
    Edit(String, usize),
}

/// The picker.
#[derive(Debug, Clone)]
pub struct Observe {
    target: String,
    host: Option<String>,
    kind: Option<SignalKind>,
    found: Vec<Source>,
    own: Vec<Source>,
    phase: Phase,
    query: String,
    input: Input,
    cursor: usize,
    help: bool,
    message: Option<Result<String, String>>,
    closed: bool,
}

impl Observe {
    /// A picker for `target` on `host` (this machine for `None`), kept to `kind`
    /// when given, with the config's sources `own`. It starts looking: give it what
    /// the probe found with [`Observe::answer`] or [`Observe::down`].
    pub fn new(
        target: &str,
        host: Option<&str>,
        kind: Option<SignalKind>,
        own: Vec<Source>,
    ) -> Self {
        Self {
            target: target.to_owned(),
            host: host.map(str::to_owned),
            kind,
            found: Vec::new(),
            own,
            phase: Phase::Looking,
            query: target.to_owned(),
            input: Input::Normal,
            cursor: 0,
            help: false,
            message: None,
            closed: false,
        }
    }

    /// The probe answered: every source on the host and the adapters that
    /// answered, or why the host could not be reached.
    pub fn answer(&mut self, found: Found) {
        match found {
            Found::Up {
                sources,
                adapters,
                problems,
            } => {
                self.found = sources;
                self.phase = Phase::Up { adapters, problems };
                self.clamp();
            }
            Found::Down(why) => self.down(why),
        }
    }

    /// The host could not be reached.
    pub fn down(&mut self, why: String) {
        self.found.clear();
        self.phase = Phase::Down(why);
        self.clamp();
    }

    /// Looking again ([`Request::Retry`]).
    pub fn looking(&mut self) {
        self.phase = Phase::Looking;
    }

    /// Say how a request went, on the footer.
    pub fn say(&mut self, message: Result<String, String>) {
        self.message = Some(message);
    }

    /// The target.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The host, `None` for this machine.
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// Where the host stands.
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// The search text.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Which line has the keys.
    pub fn input(&self) -> &Input {
        &self.input
    }

    /// Whether the help is shown.
    pub fn help(&self) -> bool {
        self.help
    }

    /// The last request's result, if it is still to be shown.
    pub fn message(&self) -> Option<&Result<String, String>> {
        self.message.as_ref()
    }

    /// Whether it closed.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// Whether the query is still the target it started with.
    pub fn untouched(&self) -> bool {
        self.query.trim() == self.target
    }

    /// Every source, found then own, kept to the kind asked for.
    pub fn all(&self) -> Vec<&Source> {
        self.found
            .iter()
            .chain(&self.own)
            .filter(|s| self.kind.is_none_or(|k| s.kind == k))
            .collect()
    }

    /// The sources the query keeps, logs first, then metrics, each in found order.
    pub fn visible(&self) -> Vec<&Source> {
        let mut out: Vec<&Source> = self
            .all()
            .into_iter()
            .filter(|s| s.matches(&self.query))
            .collect();
        out.sort_by_key(|s| s.kind);
        out
    }

    /// The index of the selected row in [`Observe::visible`].
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The selected source.
    pub fn selected(&self) -> Option<&Source> {
        self.visible().get(self.cursor).copied()
    }

    /// The command the selected source opens, as edited when editing.
    pub fn command(&self) -> Option<String> {
        match &self.input {
            Input::Edit(text, _) => Some(text.clone()),
            _ => self.selected().map(|s| s.command.clone()),
        }
    }

    fn clamp(&mut self) {
        let n = self.visible().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    fn step(&mut self, down: bool) {
        let n = self.visible().len();
        if n == 0 {
            return;
        }
        self.cursor = if down {
            (self.cursor + 1).min(n - 1)
        } else {
            self.cursor.saturating_sub(1)
        };
    }

    /// Feed a key. Returns what the caller should do, if anything.
    pub fn key(&mut self, key: Key) -> Option<Request> {
        if !matches!(key, Key::Other) {
            self.message = None;
        }
        match self.input.clone() {
            Input::Normal => self.normal(key),
            Input::Search => {
                self.search(key);
                None
            }
            Input::Edit(text, at) => self.edit(key, text, at),
        }
    }

    fn normal(&mut self, key: Key) -> Option<Request> {
        if self.help {
            if matches!(key, Key::Esc | Key::Char('?' | 'q')) {
                self.help = false;
            }
            return None;
        }
        match key {
            Key::Char('j') | Key::Down | Key::Ctrl('n') => self.step(true),
            Key::Char('k') | Key::Up | Key::Ctrl('p') => self.step(false),
            Key::Char('g') | Key::Home => self.cursor = 0,
            Key::Char('G') | Key::End => {
                self.cursor = self.visible().len().saturating_sub(1);
            }
            Key::Enter => return self.command().map(|c| Request::Open(Place::Beside, c)),
            Key::Char('t') => return self.command().map(|c| Request::Open(Place::Tab, c)),
            Key::Char('y') => return self.command().map(Request::Copy),
            Key::Char('e') => {
                if let Some(c) = self.command() {
                    let end = c.chars().count();
                    self.input = Input::Edit(c, end);
                }
            }
            Key::Char('/') => {
                // From a target nothing matched, `/` searches every source.
                if self.visible().is_empty() && self.untouched() {
                    self.query.clear();
                }
                self.input = Input::Search;
            }
            Key::Char('?') => self.help = true,
            Key::Ctrl('r') => return Some(Request::Retry),
            Key::Esc | Key::Char('q') => self.closed = true,
            _ => {}
        }
        None
    }

    fn search(&mut self, key: Key) {
        match key {
            Key::Enter | Key::Esc => self.input = Input::Normal,
            Key::Backspace => {
                self.query.pop();
            }
            Key::Ctrl('u') => self.query.clear(),
            Key::Down | Key::Ctrl('n') => self.step(true),
            Key::Up | Key::Ctrl('p') => self.step(false),
            Key::Char(c) => self.query.push(c),
            _ => {}
        }
        self.clamp();
    }

    fn edit(&mut self, key: Key, mut text: String, mut at: usize) -> Option<Request> {
        let len = text.chars().count();
        let byte = |t: &str, i: usize| t.char_indices().nth(i).map_or(t.len(), |(b, _)| b);
        match key {
            Key::Esc => {
                self.input = Input::Normal;
                return None;
            }
            Key::Enter => {
                self.input = Input::Normal;
                return Some(Request::Open(Place::Beside, text));
            }
            Key::Ctrl('t') => {
                self.input = Input::Normal;
                return Some(Request::Open(Place::Tab, text));
            }
            Key::Left => at = at.saturating_sub(1),
            Key::Right => at = (at + 1).min(len),
            Key::Home | Key::Ctrl('a') => at = 0,
            Key::End | Key::Ctrl('e') => at = len,
            Key::Backspace if at > 0 => {
                let b = byte(&text, at - 1);
                text.remove(b);
                at -= 1;
            }
            Key::Ctrl('u') => {
                text.replace_range(..byte(&text, at), "");
                at = 0;
            }
            Key::Char(c) if c.width().unwrap_or(0) > 0 || c == ' ' => {
                text.insert(byte(&text, at), c);
                at += 1;
            }
            _ => {}
        }
        self.input = Input::Edit(text, at);
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tde_core::observe::{Viewer, docker, journald, netdata};

    /// What a probe that answered says.
    pub(crate) fn up(sources: Vec<Source>, adapters: Vec<&'static str>) -> Found {
        Found::Up {
            sources,
            adapters,
            problems: Vec::new(),
        }
    }

    fn picker() -> Observe {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.answer(up(
            vec![
                journald(Some("my-host"), "api.service"),
                netdata(Some("my-host"), "api", Viewer::Visidata),
                journald(Some("my-host"), "sshd.service"),
                docker(Some("my-host"), "api", "", true),
            ],
            vec!["journald", "docker", "coolify", "netdata"],
        ));
        o
    }

    #[test]
    fn the_target_keeps_its_sources_logs_first() {
        let o = picker();
        let labels: Vec<_> = o.visible().iter().map(|s| s.label.clone()).collect();
        assert_eq!(
            labels,
            [
                "api.service, follow",
                "api container",
                "my-host · api values"
            ]
        );
        assert_eq!(o.all().len(), 4);
    }

    #[test]
    fn enter_t_and_y_hand_over_the_selected_command() {
        let mut o = picker();
        let first = o.selected().expect("a row").command.clone();
        assert_eq!(
            o.key(Key::Enter),
            Some(Request::Open(Place::Beside, first.clone()))
        );
        o.key(Key::Char('j'));
        let second = o.selected().expect("a row").command.clone();
        assert_ne!(first, second);
        assert_eq!(
            o.key(Key::Char('t')),
            Some(Request::Open(Place::Tab, second.clone()))
        );
        assert_eq!(o.key(Key::Char('y')), Some(Request::Copy(second)));
        assert!(!o.closed());
        o.key(Key::Esc);
        assert!(o.closed());
    }

    #[test]
    fn e_edits_the_command_before_opening_it() {
        let mut o = picker();
        o.key(Key::Char('e'));
        assert!(matches!(o.input(), Input::Edit(..)));
        for c in " --since today".chars() {
            o.key(Key::Char(c));
        }
        let Some(Request::Open(Place::Beside, cmd)) = o.key(Key::Enter) else {
            panic!("opens");
        };
        assert!(cmd.ends_with("| lnav --since today"), "{cmd}");
        assert_eq!(o.input(), &Input::Normal);
        // Esc drops an edit.
        o.key(Key::Char('e'));
        o.key(Key::Home);
        o.key(Key::Char('#'));
        o.key(Key::Esc);
        assert!(!o.command().expect("a row").starts_with('#'));
    }

    #[test]
    fn kind_keeps_logs_or_metrics() {
        let mut o = Observe::new("api", None, Some(SignalKind::Metrics), Vec::new());
        o.answer(up(
            vec![
                journald(None, "api.service"),
                netdata(None, "api", Viewer::Plain),
            ],
            vec!["journald", "netdata"],
        ));
        assert_eq!(o.visible().len(), 1);
        assert_eq!(o.visible()[0].kind, SignalKind::Metrics);
    }

    #[test]
    fn no_match_then_slash_searches_every_source() {
        let mut o = Observe::new("thing", Some("my-host"), None, Vec::new());
        o.answer(up(
            vec![journald(Some("my-host"), "api.service")],
            vec!["journald"],
        ));
        assert!(o.visible().is_empty());
        assert_eq!(o.key(Key::Enter), None);
        o.key(Key::Char('/'));
        assert_eq!(o.query(), "");
        assert_eq!(o.visible().len(), 1);
        for c in "ssh".chars() {
            o.key(Key::Char(c));
        }
        assert!(o.visible().is_empty());
        o.key(Key::Ctrl('u'));
        o.key(Key::Esc);
        assert_eq!(o.input(), &Input::Normal);
        assert_eq!(o.visible().len(), 1);
    }

    #[test]
    fn a_down_host_keeps_the_config_sources_and_retries() {
        let own = vec![journald(Some("my-host"), "api.service")];
        let mut o = Observe::new("api", Some("my-host"), None, own);
        o.down("no route to host".to_owned());
        assert_eq!(o.phase(), &Phase::Down("no route to host".to_owned()));
        assert_eq!(o.visible().len(), 1);
        assert_eq!(o.key(Key::Ctrl('r')), Some(Request::Retry));
        o.looking();
        assert_eq!(o.phase(), &Phase::Looking);
    }

    #[test]
    fn help_takes_the_keys_until_closed() {
        let mut o = picker();
        o.key(Key::Char('?'));
        assert!(o.help());
        assert_eq!(o.key(Key::Enter), None);
        o.key(Key::Esc);
        assert!(!o.help());
        assert!(!o.closed());
    }
}
