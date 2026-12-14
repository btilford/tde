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
//! | any | `C-c` close |
//! | normal | `j` `k` move, `⏎` open in a pane beside, `t` in a new tab, `y` copy, `e` edit first, `/` search, `?` where sources come from, `C-r` look again, `Esc` `q` close; rebound with `keys.observe` ([`ObserveKeys`]) |
//! | help | the keys of `?` and close (`keys.observe`) go back |
//! | search | type to filter, `⏎` or `Esc` back to normal, `C-u` clear |
//! | edit | type, `←` `→` `Home` `End` move, `⏎` open beside, `C-t` open in a new tab, `Esc` drop the edit |
//!
//! A down host whose last list was kept (board SurfEmpty) shows that list greyed:
//! its sources cannot be opened, and `y` copies every command shown anyway.

use tde_core::SignalKind;
use tde_core::keys::KeysConfig;
use tde_core::observe::{Found, Source};
use unicode_width::UnicodeWidthChar as _;

use crate::keys::{Key, KeyError, KeyTable};

/// `tde observe`'s normal-mode actions, which `keys.observe` binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObserveAction {
    /// The next source.
    Down,
    /// The source before.
    Up,
    /// The first source.
    Top,
    /// The last source.
    Bottom,
    /// Open the command in a new pane beside this one.
    Open,
    /// Open it in a new tab.
    Tab,
    /// Copy it (the commands, for a down host).
    Copy,
    /// Edit it before opening it.
    Edit,
    /// The search line.
    Search,
    /// Where the sources come from.
    Help,
    /// Ask the host again.
    Retry,
    /// The next environment of the providers (`--env`): all, then each in turn.
    Env,
    /// Close the picker.
    Quit,
}

impl ObserveAction {
    /// Every action, in `tde keys` order.
    pub const ALL: [Self; 13] = [
        Self::Down,
        Self::Up,
        Self::Top,
        Self::Bottom,
        Self::Open,
        Self::Tab,
        Self::Copy,
        Self::Edit,
        Self::Search,
        Self::Help,
        Self::Retry,
        Self::Env,
        Self::Quit,
    ];

    /// The name `keys.observe` uses, `observe:open`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Down => "observe:down",
            Self::Up => "observe:up",
            Self::Top => "observe:top",
            Self::Bottom => "observe:bottom",
            Self::Open => "observe:open",
            Self::Tab => "observe:tab",
            Self::Copy => "observe:copy",
            Self::Edit => "observe:edit",
            Self::Search => "observe:search",
            Self::Help => "observe:help",
            Self::Retry => "observe:retry",
            Self::Env => "observe:env",
            Self::Quit => "observe:quit",
        }
    }

    /// What it does, for `tde keys`.
    pub const fn what(self) -> &'static str {
        match self {
            Self::Down => "next source",
            Self::Up => "previous source",
            Self::Top => "first source",
            Self::Bottom => "last source",
            Self::Open => "open the command in a new pane beside",
            Self::Tab => "open it in a new tab",
            Self::Copy => "copy it (a down host: every command shown)",
            Self::Edit => "edit it first",
            Self::Search => "search the sources",
            Self::Help => "where the sources come from",
            Self::Retry => "ask the host again",
            Self::Env => "next environment of the providers",
            Self::Quit => "close",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

/// `tde observe`'s normal-mode keys: the defaults, then `keys.observe`. One key
/// each. The search line and the edited command keep their own keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserveKeys {
    map: KeyTable<ObserveAction>,
}

impl Default for ObserveKeys {
    fn default() -> Self {
        use ObserveAction as A;
        let c = Key::Char;
        Self {
            map: KeyTable::new(vec![
                (c('j'), A::Down),
                (Key::Down, A::Down),
                (Key::Ctrl('n'), A::Down),
                (c('k'), A::Up),
                (Key::Up, A::Up),
                (Key::Ctrl('p'), A::Up),
                (c('g'), A::Top),
                (Key::Home, A::Top),
                (c('G'), A::Bottom),
                (Key::End, A::Bottom),
                (Key::Enter, A::Open),
                (c('t'), A::Tab),
                (c('y'), A::Copy),
                (c('e'), A::Edit),
                (c('/'), A::Search),
                (c('?'), A::Help),
                (Key::Ctrl('r'), A::Retry),
                (c('E'), A::Env),
                (Key::Esc, A::Quit),
                (c('q'), A::Quit),
            ]),
        }
    }
}

impl ObserveKeys {
    /// The defaults with `keys.observe` over them. A sequence, an unknown action or
    /// the multiplexer prefix is refused, like the nav's keys.
    pub fn from_config(config: &KeysConfig) -> Result<Self, KeyError> {
        let mut keys = Self::default();
        keys.map
            .configure(&config.observe, &config.prefix, ObserveAction::from_name)?;
        Ok(keys)
    }

    /// The action on `key`.
    pub fn action(&self, key: Key) -> Option<ObserveAction> {
        self.map.action(key)
    }

    /// The keys of `action`, as `tde keys` writes them.
    pub fn keys_for(&self, action: ObserveAction) -> Vec<String> {
        self.map.keys_for(action)
    }

    /// The first key of `action`, for a hint on screen: `⏎`, `esc`, `C-r`. Empty
    /// when it has none.
    pub fn hint(&self, action: ObserveAction) -> String {
        self.map.hint(action).unwrap_or_default()
    }
}

/// Where an opened command goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A new pane beside this one.
    Beside,
    /// A new tab (a tmux window, a Rex tab).
    Tab,
    /// The browser, for a source with a URL: the command is the URL.
    Browser,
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
    /// The host could not be reached: why, and what became of its last list.
    Down {
        /// Why, one line.
        why: String,
        /// The last list: shown greyed with its age, none, or unreadable.
        last: Kept,
    },
}

/// A down host's last list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// None was kept (or `--fresh` forgot it).
    None,
    /// Shown greyed; made this many seconds ago.
    Age(i64),
    /// One was kept but could not be read: why, one line.
    Unread(String),
}

/// One row of the list: a source, and whether it is greyed (from a down host's
/// last list: shown, not opened).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row<'a> {
    /// The source.
    pub source: &'a Source,
    /// Whether it is from a down host's last list.
    pub greyed: bool,
}

/// What a tap on the phone layout hits ([`crate::observe_view::render_observe`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// A source, by its index in [`Observe::visible`].
    Row(usize),
    /// The `[ Open in a pane ]` button.
    Open,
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
    full: bool,
    keys: ObserveKeys,
    env: Option<String>,
    envs: Vec<String>,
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
            full: false,
            keys: ObserveKeys::default(),
            env: None,
            envs: Vec::new(),
        }
    }

    /// The providers' environments, which the env key steps through, and the one
    /// shown first (`--env`; `None`: all).
    #[must_use]
    pub fn with_envs(mut self, envs: Vec<String>, env: Option<&str>) -> Self {
        self.envs = envs;
        self.env = env.map(str::to_owned);
        self
    }

    /// The providers' environments.
    pub fn envs(&self) -> &[String] {
        &self.envs
    }

    /// The environment shown, `None` for all.
    pub fn env(&self) -> Option<&str> {
        self.env.as_deref()
    }

    /// The phone's layout (`--full`, board SurfPhoneMore): one column, rows to
    /// tap, a button to open, and the search line taking the keys from the start.
    #[must_use]
    pub fn with_full(mut self, full: bool) -> Self {
        self.full = full;
        if full {
            self.input = Input::Search;
        }
        self
    }

    /// Normal mode's keys (`keys.observe`).
    #[must_use]
    pub fn with_keys(mut self, keys: ObserveKeys) -> Self {
        self.keys = keys;
        self
    }

    /// Whether it draws the phone's layout.
    pub fn full(&self) -> bool {
        self.full
    }

    /// Normal mode's keys.
    pub fn keys(&self) -> &ObserveKeys {
        &self.keys
    }

    /// The probe answered: every source on the host and the adapters that
    /// answered, or why the host could not be reached.
    pub fn answer(&mut self, found: Found) {
        match found {
            Found::Up {
                sources,
                adapters,
                problems,
                note,
            } => {
                self.found = sources;
                self.phase = Phase::Up { adapters, problems };
                if let Some(note) = note {
                    self.message = Some(Err(note));
                }
                self.clamp();
            }
            Found::Down(why) => self.down(why),
            Found::Last { why, sources, age } => {
                self.found = sources;
                self.phase = Phase::Down {
                    why,
                    last: Kept::Age(age),
                };
                self.clamp();
            }
            Found::Unread { why, error } => {
                self.found.clear();
                self.phase = Phase::Down {
                    why,
                    last: Kept::Unread(error),
                };
                self.clamp();
            }
        }
    }

    /// The host could not be reached, and there is no last list to show.
    pub fn down(&mut self, why: String) {
        self.found.clear();
        self.phase = Phase::Down {
            why,
            last: Kept::None,
        };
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

    /// Every row, found then own, kept to the kind asked for and the environment
    /// shown. What the probe found is greyed while the host is down: it is the
    /// last list. A source whose program is not on `PATH` is greyed too.
    fn all_rows(&self) -> Vec<Row<'_>> {
        let down = matches!(self.phase, Phase::Down { .. });
        let found = self.found.iter().map(|source| Row {
            source,
            greyed: down || source.missing.is_some(),
        });
        let own = self.own.iter().map(|source| Row {
            source,
            greyed: source.missing.is_some(),
        });
        found
            .chain(own)
            .filter(|r| self.kind.is_none_or(|k| r.source.kind == k))
            .filter(|r| r.source.in_env(self.env.as_deref()))
            .collect()
    }

    /// Every source, found then own, kept to the kind asked for.
    pub fn all(&self) -> Vec<&Source> {
        self.all_rows().into_iter().map(|r| r.source).collect()
    }

    /// The rows the query keeps, logs first, then metrics, each in found order
    /// with the hosted providers' last.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut out: Vec<Row<'_>> = self
            .all_rows()
            .into_iter()
            .filter(|r| r.source.matches(&self.query))
            .collect();
        out.sort_by_key(|r| {
            (
                r.source.kind,
                matches!(r.source.origin, tde_core::observe::Origin::Provider(_)),
            )
        });
        out
    }

    /// The sources the query keeps, as [`Observe::rows`] orders them.
    pub fn visible(&self) -> Vec<&Source> {
        self.rows().into_iter().map(|r| r.source).collect()
    }

    /// Whether the selected row is greyed.
    pub fn selected_greyed(&self) -> bool {
        self.rows().get(self.cursor).is_some_and(|r| r.greyed)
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
        // C-c closes from every line, as a terminal program's interrupt.
        if key == Key::Ctrl('c') {
            self.closed = true;
            return None;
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
        use ObserveAction as A;
        if self.help {
            // The help is left by the keys that open it and close the picker, as
            // `keys.observe` binds them: an unbound `q` stays unbound here.
            if matches!(self.keys.action(key), Some(A::Help | A::Quit)) {
                self.help = false;
            }
            return None;
        }
        match self.keys.action(key)? {
            A::Down => self.step(true),
            A::Up => self.step(false),
            A::Top => self.cursor = 0,
            A::Bottom => {
                self.cursor = self.visible().len().saturating_sub(1);
            }
            A::Open => return self.open(Place::Beside),
            A::Tab => return self.open(Place::Tab),
            A::Copy => return self.copy(),
            A::Edit => {
                if self.refused() {
                    return None;
                }
                if let Some(c) = self.command() {
                    let end = c.chars().count();
                    self.input = Input::Edit(c, end);
                }
            }
            A::Search => {
                // From a target nothing matched, `/` searches every source.
                if self.visible().is_empty() && self.untouched() {
                    self.query.clear();
                }
                self.input = Input::Search;
            }
            A::Help => self.help = true,
            A::Retry => return Some(Request::Retry),
            A::Env => self.next_env(),
            A::Quit => self.closed = true,
        }
        None
    }

    /// Show the next environment: all, then each of the providers' in turn.
    fn next_env(&mut self) {
        if self.envs.is_empty() {
            self.message = Some(Err("no provider names an env".to_owned()));
            return;
        }
        let at = self
            .env
            .as_ref()
            .and_then(|e| self.envs.iter().position(|x| x == e));
        self.env = match at {
            None => self.envs.first().cloned(),
            Some(i) => self.envs.get(i + 1).cloned(),
        };
        self.message = Some(Ok(format!("env: {}", self.env.as_deref().unwrap_or("all"))));
        self.clamp();
    }

    /// Whether the selected source is greyed, saying so on the footer when it is:
    /// a down host's last list is shown, not opened, and a source whose program
    /// is missing says how to get it.
    fn refused(&mut self) -> bool {
        if !self.selected_greyed() {
            return false;
        }
        if let Some(why) = self.selected().and_then(|s| s.missing.clone()) {
            self.message = Some(Err(why));
            return true;
        }
        let host = self
            .host
            .as_deref()
            .unwrap_or(tde_core::observe::THIS_MACHINE);
        let copy = self.keys.hint(ObserveAction::Copy);
        self.message = Some(Err(if copy.is_empty() {
            format!("{host} is down")
        } else {
            format!("{host} is down: {copy} copies the commands")
        }));
        true
    }

    /// Open the selected command in `place`, unless its host is down; a source
    /// with a URL opens it in the browser instead.
    fn open(&mut self, place: Place) -> Option<Request> {
        if self.refused() {
            return None;
        }
        if let Some(url) = self.selected().and_then(|s| s.url.clone()) {
            return Some(Request::Open(Place::Browser, url));
        }
        self.command().map(|c| Request::Open(place, c))
    }

    /// Copy the selected command; with the host down, every command shown, one a
    /// line (board SurfEmpty: "copy the commands anyway").
    fn copy(&self) -> Option<Request> {
        if matches!(self.phase, Phase::Down { .. }) {
            let all: Vec<String> = self.visible().iter().map(|s| s.command.clone()).collect();
            return (!all.is_empty()).then(|| Request::Copy(all.join("\n")));
        }
        self.command().map(Request::Copy)
    }

    /// A tap on the phone layout: a row selects it, the button opens it beside.
    pub fn tap(&mut self, hit: Hit) -> Option<Request> {
        self.message = None;
        match hit {
            Hit::Row(i) => {
                if i < self.visible().len() {
                    self.cursor = i;
                }
                None
            }
            Hit::Open => {
                if matches!(self.input, Input::Edit(..)) {
                    return self.edit(Key::Enter, self.command().unwrap_or_default(), 0);
                }
                self.open(Place::Beside)
            }
        }
    }

    /// Scroll the list: the wheel on the phone layout.
    pub fn scroll(&mut self, down: bool) {
        self.step(down);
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

    /// A picker over the host's sources and the sample providers.
    fn with_providers() -> Observe {
        let providers = tde_core::observe::provider::sample();
        let own = tde_core::ObserveConfig {
            providers: providers.clone(),
            ..tde_core::ObserveConfig::default()
        }
        .provider_sources("api", None, Viewer::Visidata)
        .expect("sources");
        let mut o = Observe::new("api", Some("my-host"), None, own)
            .with_envs(tde_core::observe::provider::envs(&providers), None);
        o.answer(up(
            vec![journald(Some("my-host"), "api.service")],
            vec!["journald"],
        ));
        o
    }

    #[test]
    fn the_env_key_steps_through_the_providers_environments() {
        let mut o = with_providers();
        let n = o.visible().len();
        assert!(
            o.visible()
                .iter()
                .any(|s| s.env.as_deref() == Some("staging"))
        );
        o.key(Key::Char('E'));
        assert_eq!(o.env(), Some("prod"));
        assert_eq!(o.message(), Some(&Ok("env: prod".to_owned())));
        let prod = o.visible();
        assert!(prod.len() < n);
        assert!(prod.iter().all(|s| s.env.as_deref() != Some("staging")));
        assert!(
            prod.iter().any(|s| s.origin.name() == "journald"),
            "the host's stay"
        );
        o.key(Key::Char('E'));
        assert_eq!(o.env(), Some("staging"));
        o.key(Key::Char('E'));
        assert_eq!(o.env(), None, "back to all");
        assert_eq!(o.visible().len(), n);
    }

    #[test]
    fn a_url_row_opens_in_the_browser() {
        let mut o = with_providers();
        o.key(Key::Char('/'));
        for c in " kibana".chars() {
            o.key(Key::Char(c));
        }
        o.key(Key::Enter);
        let url = o
            .selected()
            .and_then(|s| s.url.clone())
            .expect("the Kibana row");
        assert_eq!(o.key(Key::Enter), Some(Request::Open(Place::Browser, url)));
    }

    #[test]
    fn a_missing_program_greys_its_row_and_says_how_to_get_it() {
        let mut aws = tde_core::observe::provider::sample()[0]
            .sources("api", None, Viewer::Plain)
            .expect("sources");
        aws[0].missing = Some("aws is not on PATH: install the AWS CLI".to_owned());
        let mut o = Observe::new("api", None, None, aws);
        o.answer(up(Vec::new(), Vec::new()));
        assert!(o.selected_greyed());
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(
            o.message(),
            Some(&Err("aws is not on PATH: install the AWS CLI".to_owned()))
        );
        assert!(
            matches!(o.key(Key::Char('y')), Some(Request::Copy(_))),
            "still copied"
        );
    }

    /// What a probe that answered says.
    pub(crate) fn up(sources: Vec<Source>, adapters: Vec<&'static str>) -> Found {
        Found::Up {
            sources,
            adapters,
            problems: Vec::new(),
            note: None,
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
        assert_eq!(
            o.phase(),
            &Phase::Down {
                why: "no route to host".to_owned(),
                last: Kept::None
            }
        );
        assert_eq!(o.visible().len(), 1);
        assert_eq!(o.key(Key::Ctrl('r')), Some(Request::Retry));
        o.looking();
        assert_eq!(o.phase(), &Phase::Looking);
    }

    #[test]
    fn a_down_host_s_last_list_is_greyed_and_copied_whole() {
        let own = vec![journald(Some("my-host"), "own.service")];
        let mut o = Observe::new("api", Some("my-host"), None, own);
        o.answer(Found::Last {
            why: "no route to host".to_owned(),
            sources: vec![
                journald(Some("my-host"), "api.service"),
                docker(Some("my-host"), "api", "", false),
            ],
            age: 7200,
        });
        assert_eq!(
            o.phase(),
            &Phase::Down {
                why: "no route to host".to_owned(),
                last: Kept::Age(7200)
            }
        );
        let rows = o.rows();
        assert_eq!(rows.len(), 2, "own.service is not the target");
        assert!(rows.iter().all(|r| r.greyed));
        // A greyed source is not opened or edited: the footer says why.
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(
            o.message(),
            Some(&Err("my-host is down: y copies the commands".to_owned()))
        );
        assert_eq!(o.key(Key::Char('t')), None);
        o.key(Key::Char('e'));
        assert_eq!(o.input(), &Input::Normal);
        // y copies every command shown, one a line.
        let Some(Request::Copy(all)) = o.key(Key::Char('y')) else {
            panic!("copies");
        };
        assert_eq!(all.lines().count(), 2, "{all}");
        assert!(
            all.lines().all(|l| l.starts_with("ssh -- my-host")),
            "{all}"
        );
        // The config's own source is not greyed, and still opens.
        o.key(Key::Char('/'));
        o.key(Key::Ctrl('u'));
        for c in "own".chars() {
            o.key(Key::Char(c));
        }
        o.key(Key::Esc);
        assert_eq!(o.selected().expect("own").label, "own.service, follow");
        assert!(!o.selected_greyed());
        assert!(matches!(
            o.key(Key::Enter),
            Some(Request::Open(Place::Beside, _))
        ));
        // The host answering again ungreys the list.
        o.answer(up(
            vec![journald(Some("my-host"), "api.service")],
            vec!["journald"],
        ));
        assert!(o.rows().iter().all(|r| !r.greyed));
    }

    #[test]
    fn keys_observe_rebinds_normal_mode() {
        let mut cfg = KeysConfig::default();
        cfg.observe.insert("o".into(), "observe:open".into());
        cfg.observe.insert("enter".into(), "none".into());
        let keys = ObserveKeys::from_config(&cfg).expect("keys");
        assert_eq!(keys.hint(ObserveAction::Open), "o");
        let mut o = picker().with_keys(keys);
        assert_eq!(o.key(Key::Enter), None, "enter unbound");
        assert!(matches!(
            o.key(Key::Char('o')),
            Some(Request::Open(Place::Beside, _))
        ));
        // The prefix, a sequence or an unknown action is refused.
        for (k, a) in [
            ("C-b", "observe:open"),
            ("g g", "observe:top"),
            ("x", "observe:nope"),
        ] {
            let mut cfg = KeysConfig::default();
            cfg.observe.insert(k.into(), a.into());
            assert!(ObserveKeys::from_config(&cfg).is_err(), "{k}: {a}");
        }
        assert_eq!(
            ObserveKeys::default().keys_for(ObserveAction::Down),
            ["j", "down", "C-n"]
        );
    }

    #[test]
    fn the_phone_starts_in_search_and_taps_select_and_open() {
        let mut o = picker().with_full(true);
        assert!(o.full());
        assert_eq!(o.input(), &Input::Search);
        o.key(Key::Char('j'));
        assert_eq!(o.query(), "apij", "typed, not moved");
        o.key(Key::Backspace);
        assert_eq!(o.tap(Hit::Row(1)), None);
        assert_eq!(o.cursor(), 1);
        assert_eq!(o.tap(Hit::Row(99)), None);
        assert_eq!(o.cursor(), 1);
        let second = o.selected().expect("a row").command.clone();
        assert_eq!(o.tap(Hit::Open), Some(Request::Open(Place::Beside, second)));
        o.scroll(false);
        assert_eq!(o.cursor(), 0);
    }

    #[test]
    fn ctrl_c_closes_from_every_line() {
        let mut o = picker();
        o.key(Key::Char('e'));
        o.key(Key::Ctrl('c'));
        assert!(o.closed());
        let mut o = picker().with_full(true);
        o.key(Key::Ctrl('c'));
        assert!(o.closed(), "from the search line");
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

    /// The help is left by the keymap's keys, not by `Esc`, `?` and `q` whatever
    /// `keys.observe` says.
    #[test]
    fn help_follows_keys_observe() {
        let mut cfg = KeysConfig::default();
        for k in ["esc", "q", "?"] {
            cfg.observe.insert(k.into(), "none".into());
        }
        cfg.observe.insert("h".into(), "observe:help".into());
        cfg.observe.insert("x".into(), "observe:quit".into());
        let mut o = picker().with_keys(ObserveKeys::from_config(&cfg).expect("keys"));
        o.key(Key::Char('?'));
        assert!(!o.help(), "? unbound");
        o.key(Key::Char('h'));
        assert!(o.help());
        for k in [Key::Esc, Key::Char('q'), Key::Char('?')] {
            o.key(k);
            assert!(o.help(), "{k:?} is unbound");
        }
        o.key(Key::Char('x'));
        assert!(!o.help() && !o.closed(), "quit leaves the help first");
        o.key(Key::Char('h'));
        o.key(Key::Char('h'));
        assert!(!o.help());
    }

    #[test]
    fn a_list_that_could_not_be_kept_or_read_says_so() {
        let mut o = Observe::new("api", Some("my-host"), None, Vec::new());
        o.answer(Found::Up {
            sources: vec![journald(Some("my-host"), "api.service")],
            adapters: vec!["journald"],
            problems: Vec::new(),
            note: Some("the list could not be kept: disk full".to_owned()),
        });
        assert_eq!(
            o.message(),
            Some(&Err("the list could not be kept: disk full".to_owned()))
        );
        // Said once: the next key clears it.
        o.key(Key::Char('j'));
        assert_eq!(o.message(), None);
        o.answer(Found::Unread {
            why: "no route".to_owned(),
            error: "not a list".to_owned(),
        });
        assert_eq!(
            o.phase(),
            &Phase::Down {
                why: "no route".to_owned(),
                last: Kept::Unread("not a list".to_owned())
            }
        );
        assert!(o.visible().is_empty());
    }
}
