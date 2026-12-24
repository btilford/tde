//! `tde configure`'s questions, and the full-screen front end over them (story
//! tde-configure, board SurfConfigure, decisions 44, 51, 55, 56).
//!
//! The questions are data: a [`Form`] of [`Section`]s, each a list of [`Question`]s
//! with a [`Kind`] and a default [`Answer`]. `tde configure` builds the form from the
//! config as it is and turns [`Answers`] into edits of `config.yaml`; it asks the
//! questions either on a line prompt or here, full screen. This module holds only
//! the state of the full-screen form and turns keys into answers. It never edits
//! anything: a [`Drafter`] (the CLI) says what the answers would write, and
//! [`crate::configure_view`] draws the three panes: the sections with their progress,
//! the questions of one, and that live preview.
//!
//! Answers are kept for every section until the end, so `b` (or a digit, or the
//! section list) goes back to any section and finds its answers as they were.
//! Nothing is written from here: the last step, "review and write", ends with
//! [`Outcome::Write`], [`Outcome::Print`] or [`Outcome::Skip`], and the CLI does the
//! one write (or installs the hooks) after the terminal is given back.
//!
//! Keys (vim first, P14):
//!
//! | Where | Keys |
//! |---|---|
//! | questions | `j` `k` row, `g` `G` first or last row, `h` `l` choose, `space` toggle, `i` or `e` type, `a` add, `x` or `d` remove, `⏎` next section, `b` back, `1`-`9` a section, `0` the review, `Tab` the section list |
//! | section list | `j` `k` move, `g` `G` first or last, `⏎` or `l` open, `Esc`, `Tab` or `h` back to the questions |
//! | review | `w` write, `p` print the YAML, `n` skip, `b` back |
//! | typing (INS) | type, `⏎` take it, `Esc` drop it, `C-u` clear |
//! | anywhere | `C-d` `C-u` scroll the preview, `?` these keys, `q` (or `C-c`, even typing) quit with nothing written |

use std::collections::BTreeMap;

use tde_core::Theme;

use crate::keys::Key;

/// One choice of a [`Kind::Choice`] or one item of a [`Kind::Checks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opt {
    /// The value written (or the agent named).
    pub value: String,
    /// A note beside it: `found`, where the hooks go, `not found on PATH`.
    pub note: String,
}

impl Opt {
    /// A value and its note.
    pub fn new(value: impl Into<String>, note: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            note: note.into(),
        }
    }
}

/// What a question takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// One of these.
    Choice {
        /// The options, in order.
        options: Vec<Opt>,
    },
    /// Yes or no.
    YesNo,
    /// A line of text; `one_word` refuses spaces (a key).
    Text {
        /// Refuse spaces: the answer is one key.
        one_word: bool,
    },
    /// Any of these items (the agents whose hooks to install).
    Checks {
        /// The items, in order.
        items: Vec<Opt>,
    },
    /// New entries, each a value for every field (a group: its name, its
    /// directories).
    Entries {
        /// The fields of an entry, as asked.
        fields: Vec<String>,
    },
    /// A theme color: one of `choices` (`""` is unset, the default), or one typed.
    Color {
        /// The colors `h` and `l` step through; `""` is unset.
        choices: Vec<String>,
        /// What unset draws: tde's default for the token on this terminal's
        /// background, shown beside the swatch.
        default: tde_core::Color,
        /// Where the default depends on another answer (`theme.background`): the
        /// default for each of its values, read as that answer changes.
        follows: Option<Follows>,
    },
}

/// A [`Kind::Color`]'s default that depends on another question's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follows {
    /// The question it depends on.
    pub question: String,
    /// The default for each of its values; another value keeps the plain default.
    pub defaults: Vec<(String, tde_core::Color)>,
}

/// One answer. Every question has one from the start: its default, the current
/// value, so answering nothing changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// None given: the current value stays. A choice whose current value is not one
    /// of its options starts here.
    Keep,
    /// A [`Kind::Choice`].
    Pick(String),
    /// A [`Kind::YesNo`].
    Yes(bool),
    /// A [`Kind::Text`].
    Text(String),
    /// A [`Kind::Checks`]: the values checked.
    Checks(Vec<String>),
    /// A [`Kind::Entries`]: each entry's field values.
    Entries(Vec<Vec<String>>),
    /// A [`Kind::Color`]: `None` is unset.
    Color(Option<String>),
}

impl Answer {
    /// How the section list and the summary say it.
    pub fn brief(&self) -> String {
        match self {
            Self::Keep => "as is".to_owned(),
            Self::Pick(v) | Self::Text(v) => v.clone(),
            Self::Yes(true) => "on".to_owned(),
            Self::Yes(false) => "off".to_owned(),
            Self::Checks(v) if v.is_empty() => "none".to_owned(),
            Self::Checks(v) => v.join(", "),
            Self::Entries(v) if v.is_empty() => "none new".to_owned(),
            Self::Entries(v) => format!("{} new", v.len()),
            Self::Color(None) => "default".to_owned(),
            Self::Color(Some(c)) => c.clone(),
        }
    }
}

/// One question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// What the CLI knows it by (`default_mux`, `nav.start`).
    pub id: String,
    /// What it asks, short.
    pub label: String,
    /// One more line about it, shown under the questions for the row the cursor is on.
    pub help: String,
    /// What it takes.
    pub kind: Kind,
    /// Its starting answer: the current value.
    pub default: Answer,
    /// For the section list: `Some("")` names the answer alone, `Some("nav")` as
    /// `nav full` (named answers come first); `None` leaves it out.
    pub short: Option<String>,
    /// Left out of the section list while its answer is this: a default not worth
    /// saying (the multiplexer prefix while it is `C-b`).
    pub quiet: Option<Answer>,
    /// Asked only full screen: a line prompt skips it and keeps the current value
    /// (the theme colors, which want to be seen while chosen).
    pub full_screen_only: bool,
}

impl Question {
    /// A question with no help, no summary, asked on both front ends.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        kind: Kind,
        default: Answer,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            help: String::new(),
            kind,
            default,
            short: None,
            quiet: None,
            full_screen_only: false,
        }
    }

    #[must_use]
    /// One more line about it.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    #[must_use]
    /// Name its answer in the section list: `""` alone, `"nav"` as `nav full`.
    pub fn short(mut self, short: impl Into<String>) -> Self {
        self.short = Some(short.into());
        self
    }

    #[must_use]
    /// Leave it out of the section list while its answer is `a`.
    pub fn quiet_at(mut self, a: Answer) -> Self {
        self.quiet = Some(a);
        self
    }

    #[must_use]
    /// Ask it only full screen.
    pub const fn full_screen_only(mut self) -> Self {
        self.full_screen_only = true;
        self
    }
}

/// One section: `multiplexer`, `layout`, `agent hooks` ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Its name in the list (`agent hooks`).
    pub name: String,
    /// What `tde configure <section>` calls it (`hooks`).
    pub arg: String,
    /// The heading over its questions (`AGENT HOOKS · status for the nav ...`).
    pub title: String,
    /// What to know before answering, a paragraph a line.
    pub intro: Vec<String>,
    /// Its questions, in order.
    pub questions: Vec<Question>,
    /// What to know after: undo, what is set by hand.
    pub outro: Vec<String>,
}

/// Every section asked this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    /// The sections, in the order asked.
    pub sections: Vec<Section>,
}

/// Each question's answer, by its id.
pub type Answers = BTreeMap<String, Answer>;

impl Form {
    /// Every question at its default.
    pub fn defaults(&self) -> Answers {
        self.sections
            .iter()
            .flat_map(|s| &s.questions)
            .map(|q| (q.id.clone(), q.default.clone()))
            .collect()
    }
}

/// What the answers would do, from the [`Drafter`].
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// The config file, as shown (`~/.config/tde/config.yaml`).
    pub path: String,
    /// When a symlink (stow) is in the way: where the write goes.
    pub link: Option<String>,
    /// No file yet: it is written from the documented defaults, plus the diff.
    pub new_file: bool,
    /// The unified diff from the file as it is (or the defaults) to what would be
    /// written. Empty: nothing changes.
    pub diff: Vec<String>,
    /// Answers that could not be written, and why.
    pub notes: Vec<String>,
    /// The agent hooks that would be installed: `claude: ~/.claude/settings.json`.
    pub hooks: Vec<String>,
    /// The theme the answers make, for the swatch.
    pub theme: Theme,
    /// What depth this terminal draws at and why (`truecolor (COLORTERM)`), for the
    /// swatch's header. Empty: not said.
    pub depth: String,
}

/// Says what the answers would write. The CLI's: it edits a copy of the config.
pub trait Drafter {
    /// What `answers` would write and install.
    fn preview(&self, answers: &Answers) -> Preview;
}

/// How the form ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Not ended: still asking.
    Asking,
    /// `q`: nothing written, nothing installed.
    Quit,
    /// Write the config (and install the hooks).
    Write,
    /// Print the YAML; install nothing.
    Print,
    /// Write nothing, install nothing.
    Skip,
    /// A dry run, reviewed to the end: show the diff, write nothing.
    DryRunReviewed,
}

/// A row the cursor can be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// A question that is one row: a choice, yes or no, text, a color.
    Question(usize),
    /// Item `i` of a [`Kind::Checks`] question.
    Item(usize, usize),
    /// Entry `i` of a [`Kind::Entries`] question.
    Entry(usize, usize),
    /// "Add one" under a [`Kind::Entries`] question.
    Add(usize),
}

impl Row {
    /// The question it belongs to.
    pub const fn question(self) -> usize {
        match self {
            Self::Question(q) | Self::Item(q, _) | Self::Entry(q, _) | Self::Add(q) => q,
        }
    }
}

/// A line being typed: a text answer, a color, or a new entry field by field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The question.
    pub question: usize,
    /// For an entry: the field being typed, and the ones already taken.
    pub field: usize,
    /// The fields typed so far.
    pub taken: Vec<String>,
    /// The line being typed.
    pub text: String,
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The questions of a section (or the review).
    Questions,
    /// The section list, its cursor.
    Sections(usize),
}

/// The full-screen form.
#[derive(Debug, Clone)]
pub struct Configure {
    form: Form,
    answers: Answers,
    preview: Option<Preview>,
    dirty: bool,
    /// Since when a preview has been drafting on a worker ([`Configure::to_draft`]),
    /// while one is: the preview pane spins.
    drafting: Option<std::time::Instant>,
    /// Why the last draft could not be made (the drafter panicked, or its worker
    /// stopped): the pane says so instead of spinning. Cleared by the next draft.
    draft_failed: Option<String>,
    /// The section shown; `form.sections.len()` is the review.
    section: usize,
    row: usize,
    focus: Focus,
    input: Option<Input>,
    help: bool,
    /// Sections answered (left forward with `⏎`).
    done: Vec<bool>,
    status: Option<String>,
    scroll: usize,
    dry_run: bool,
    outcome: Outcome,
}

impl Configure {
    /// The form at its defaults, on its first section. `dry_run`: the review
    /// writes nothing.
    pub fn new(form: Form, dry_run: bool) -> Self {
        let answers = form.defaults();
        let n = form.sections.len();
        Self {
            form,
            answers,
            preview: None,
            dirty: true,
            drafting: None,
            draft_failed: None,
            section: 0,
            row: 0,
            focus: Focus::Questions,
            input: None,
            help: false,
            done: vec![false; n],
            status: None,
            scroll: 0,
            dry_run,
            outcome: Outcome::Asking,
        }
    }

    /// The questions.
    pub const fn form(&self) -> &Form {
        &self.form
    }

    /// Every answer, by question id.
    pub const fn answers(&self) -> &Answers {
        &self.answers
    }

    /// The question's answer (its default until one is given).
    pub fn answer(&self, id: &str) -> &Answer {
        self.answers.get(id).unwrap_or(&Answer::Keep)
    }

    /// What an unset [`Kind::Color`] question draws now: its default for the
    /// current answer to the question it follows, else its plain default.
    pub fn color_default(&self, q: &Question) -> Option<tde_core::Color> {
        let Kind::Color {
            default, follows, ..
        } = &q.kind
        else {
            return None;
        };
        let picked = follows
            .as_ref()
            .and_then(|f| match self.answer(&f.question) {
                Answer::Pick(v) => f.defaults.iter().find(|(k, _)| k == v).map(|(_, c)| *c),
                _ => None,
            });
        Some(picked.unwrap_or(*default))
    }

    /// How it ended, or [`Outcome::Asking`] while it has not.
    pub const fn outcome(&self) -> Outcome {
        self.outcome
    }

    /// Whether it ended.
    pub fn closed(&self) -> bool {
        self.outcome != Outcome::Asking
    }

    /// A dry run: the review writes nothing.
    pub const fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// The section shown: `None` is the review.
    pub fn section(&self) -> Option<&Section> {
        self.form.sections.get(self.section)
    }

    /// Its place, from 0; the review is the last.
    pub const fn section_index(&self) -> usize {
        self.section
    }

    /// How many steps there are: every section and the review.
    pub fn steps(&self) -> usize {
        self.form.sections.len() + 1
    }

    /// Whether a section was answered and left with `⏎`.
    pub fn is_done(&self, section: usize) -> bool {
        self.done.get(section).copied().unwrap_or(false)
    }

    /// Where the keys go.
    pub const fn focus(&self) -> Focus {
        self.focus
    }

    /// The line being typed, if any.
    pub const fn input(&self) -> Option<&Input> {
        self.input.as_ref()
    }

    /// Whether the key menu (`?`) is open.
    pub const fn help_open(&self) -> bool {
        self.help
    }

    /// A message for the last key: why a value was refused.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// How far the preview is scrolled.
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// What the drafter last said the answers do.
    pub const fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// The row the cursor is on.
    pub fn cursor(&self) -> Option<Row> {
        self.rows().get(self.row).copied()
    }

    /// The answers to draft a preview of, when one changed since the last: the
    /// caller drafts them on a worker and hands the preview to [`Configure::drafted`].
    /// The pane spins until then.
    pub fn to_draft(&mut self) -> Option<Answers> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        self.drafting.get_or_insert_with(std::time::Instant::now);
        Some(self.answers.clone())
    }

    /// A drafted preview. `last`: it is of the latest answers handed out, so the
    /// pane stops spinning; an older one is shown meanwhile.
    pub fn drafted(&mut self, preview: Preview, last: bool) {
        self.preview = Some(preview);
        self.draft_failed = None;
        if last && !self.dirty {
            self.drafting = None;
        }
    }

    /// The draft could not be made, and why: the pane stops spinning and says so.
    /// The last preview, if any, stays under it; a changed answer drafts again.
    pub fn draft_failed(&mut self, why: impl Into<String>) {
        self.draft_failed = Some(why.into());
        self.drafting = None;
    }

    /// Why the last draft could not be made, until one is.
    pub fn draft_failure(&self) -> Option<&str> {
        self.draft_failed.as_deref()
    }

    /// Since when the preview has been drafting, while it is.
    pub const fn drafting(&self) -> Option<std::time::Instant> {
        self.drafting
    }

    /// Ask the drafter again when an answer changed since it last said.
    pub fn refresh(&mut self, drafter: &dyn Drafter) {
        if self.dirty {
            self.preview = Some(drafter.preview(&self.answers));
            self.dirty = false;
        }
    }

    /// The rows of the section shown, in order.
    pub fn rows(&self) -> Vec<Row> {
        let Some(s) = self.section() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for (qi, q) in s.questions.iter().enumerate() {
            match &q.kind {
                Kind::Checks { items } => rows.extend((0..items.len()).map(|i| Row::Item(qi, i))),
                Kind::Entries { .. } => {
                    let n = match self.answer(&q.id) {
                        Answer::Entries(e) => e.len(),
                        _ => 0,
                    };
                    rows.extend((0..n).map(|i| Row::Entry(qi, i)));
                    rows.push(Row::Add(qi));
                }
                _ => rows.push(Row::Question(qi)),
            }
        }
        rows
    }

    /// A section's line in the list: its answers, short. Colors are summed up as one
    /// palette first (`terminal colors`), then the answers named (`nav full`), then the bare
    /// ones; a choice adds its note (`tmux (found)`).
    pub fn summary(&self, section: usize) -> String {
        let Some(s) = self.form.sections.get(section) else {
            return String::new();
        };
        if s.questions.is_empty() {
            return "nothing yet".to_owned();
        }
        let mut parts: Vec<String> = self.palette(s).into_iter().collect();
        let mut bare: Vec<String> = Vec::new();
        for q in &s.questions {
            let Some(short) = q.short.as_deref() else {
                continue;
            };
            let a = self.answer(&q.id);
            if q.quiet.as_ref() == Some(a) {
                continue;
            }
            let mut said = a.brief();
            if let (Kind::Choice { options }, Answer::Pick(v)) = (&q.kind, a)
                && let Some(o) = options.iter().find(|o| o.value == *v)
                && !o.note.is_empty()
            {
                said = format!("{said} ({})", o.note);
            }
            if short.is_empty() {
                bare.push(said);
            } else {
                parts.push(format!("{short} {said}"));
            }
        }
        parts.extend(bare);
        parts.join(", ")
    }

    /// The colors a section's [`Kind::Color`] answers need: `terminal colors` while every
    /// one is unset or one of the 16 (or `default`, `dim`, `inverse`), `256 colors`
    /// once one is `color16` or above, `RGB` once one is `#rrggbb`.
    fn palette(&self, s: &Section) -> Option<String> {
        let colors: Vec<&Question> = s
            .questions
            .iter()
            .filter(|q| matches!(q.kind, Kind::Color { .. }))
            .collect();
        if colors.is_empty() {
            return None;
        }
        let depth = colors
            .iter()
            .filter_map(|q| match self.answer(&q.id) {
                Answer::Color(Some(c)) => c.parse::<tde_core::Color>().ok(),
                _ => None,
            })
            .map(|c| match c {
                tde_core::Color::Rgb(_) => 2,
                tde_core::Color::Indexed(_) => 1,
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        Some(["terminal colors", "256 colors", "RGB"][depth].to_owned())
    }

    fn question(&self, qi: usize) -> Option<&Question> {
        self.section().and_then(|s| s.questions.get(qi))
    }

    fn set(&mut self, id: &str, a: Answer) {
        if self.answers.get(id) != Some(&a) {
            self.answers.insert(id.to_owned(), a);
            self.dirty = true;
        }
    }

    /// Show section `to` (the review when it is the last step).
    fn go(&mut self, to: usize) {
        self.section = to.min(self.form.sections.len());
        self.row = 0;
        self.scroll = 0;
        self.focus = Focus::Questions;
    }

    fn next(&mut self) {
        if let Some(d) = self.done.get_mut(self.section) {
            *d = true;
        }
        self.go(self.section + 1);
    }

    fn back(&mut self) {
        if self.section == 0 {
            self.status = Some("this is the first section".to_owned());
        } else {
            self.go(self.section - 1);
        }
    }

    /// Handle one key.
    pub fn key(&mut self, key: Key) {
        if self.closed() {
            return;
        }
        self.status = None;
        // C-c quits from anywhere, a line being typed included: nothing is written.
        if key == Key::Ctrl('c') {
            self.outcome = Outcome::Quit;
            return;
        }
        if self.help {
            if matches!(key, Key::Esc | Key::Enter | Key::Char('q' | '?')) {
                self.help = false;
            }
            return;
        }
        if self.input.is_some() {
            self.input_key(key);
            return;
        }
        match key {
            Key::Char('q') => {
                self.outcome = Outcome::Quit;
                return;
            }
            Key::Char('?') => {
                self.help = true;
                return;
            }
            Key::Ctrl('d') | Key::PageDown => {
                self.scroll += 8;
                return;
            }
            Key::Ctrl('u') | Key::PageUp => {
                self.scroll = self.scroll.saturating_sub(8);
                return;
            }
            _ => {}
        }
        if let Focus::Sections(at) = self.focus {
            self.list_key(at, key);
            return;
        }
        match key {
            Key::Char('b') => return self.back(),
            Key::Tab => {
                self.focus = Focus::Sections(self.section);
                return;
            }
            Key::Char(c @ '1'..='9') => {
                let n = c.to_digit(10).map_or(0, |d| d as usize) - 1;
                if n < self.steps() {
                    self.go(n);
                }
                return;
            }
            // The last step, "review and write", whatever the count: past nine
            // sections a digit no longer reaches it.
            Key::Char('0') => {
                self.go(self.steps() - 1);
                return;
            }
            Key::Esc => {
                self.status = Some("q quits with nothing written; b goes back".to_owned());
                return;
            }
            _ => {}
        }
        if self.section().is_none() {
            self.review_key(key);
        } else {
            self.question_key(key);
        }
    }

    fn list_key(&mut self, at: usize, key: Key) {
        let last = self.steps() - 1;
        match key {
            Key::Char('j') | Key::Down => self.focus = Focus::Sections((at + 1).min(last)),
            Key::Char('k') | Key::Up => self.focus = Focus::Sections(at.saturating_sub(1)),
            Key::Char('g') | Key::Home => self.focus = Focus::Sections(0),
            Key::Char('G') | Key::End => self.focus = Focus::Sections(last),
            Key::Enter | Key::Char('l') => self.go(at),
            Key::Esc | Key::Tab | Key::Char('h') => self.focus = Focus::Questions,
            _ => {}
        }
    }

    fn review_key(&mut self, key: Key) {
        match (self.dry_run, key) {
            (_, Key::Char('j') | Key::Down) => self.scroll += 1,
            (_, Key::Char('k') | Key::Up) => self.scroll = self.scroll.saturating_sub(1),
            (true, Key::Enter | Key::Char('n' | 'w')) => self.outcome = Outcome::DryRunReviewed,
            (true, Key::Char('p')) => self.outcome = Outcome::Print,
            (false, Key::Char('w')) => self.outcome = Outcome::Write,
            (false, Key::Char('p')) => self.outcome = Outcome::Print,
            (false, Key::Char('n')) => self.outcome = Outcome::Skip,
            (false, Key::Enter) => {
                self.status = Some("w writes, p prints the YAML, n skips".to_owned());
            }
            _ => {}
        }
    }

    fn question_key(&mut self, key: Key) {
        let rows = self.rows();
        let last = rows.len().saturating_sub(1);
        match key {
            Key::Char('j') | Key::Down => self.row = (self.row + 1).min(last),
            Key::Char('k') | Key::Up => self.row = self.row.saturating_sub(1),
            Key::Char('g') | Key::Home => self.row = 0,
            Key::Char('G') | Key::End => self.row = last,
            Key::Enter => self.next(),
            Key::Char('l') | Key::Right => self.cycle(true),
            Key::Char('h') | Key::Left => self.cycle(false),
            Key::Char(' ') => self.toggle(),
            Key::Char('i' | 'a' | 'e') => self.edit(),
            Key::Char('x' | 'd') => self.remove(),
            _ => {}
        }
    }

    /// `h` / `l`: the previous or next choice, or color; yes and no swap.
    fn cycle(&mut self, forward: bool) {
        let Some(Row::Question(qi)) = self.cursor() else {
            return;
        };
        let Some(q) = self.question(qi).cloned() else {
            return;
        };
        let step = |i: Option<usize>, n: usize| -> usize {
            match (i, forward) {
                (None, true) => 0,
                (None, false) => n - 1,
                (Some(i), true) => (i + 1) % n,
                (Some(i), false) => (i + n - 1) % n,
            }
        };
        let cur = self.answer(&q.id).clone();
        let new = match (&q.kind, cur) {
            (Kind::Choice { options }, cur) if !options.is_empty() => {
                let at = match &cur {
                    Answer::Pick(v) => options.iter().position(|o| &o.value == v),
                    _ => None,
                };
                Answer::Pick(options[step(at, options.len())].value.clone())
            }
            (Kind::YesNo, Answer::Yes(y)) => Answer::Yes(!y),
            (Kind::YesNo, _) => Answer::Yes(true),
            (Kind::Color { choices, .. }, cur) if !choices.is_empty() => {
                let now = match &cur {
                    Answer::Color(c) => c.clone().unwrap_or_default(),
                    _ => String::new(),
                };
                let at = choices.iter().position(|c| *c == now);
                let c = choices[step(at, choices.len())].clone();
                Answer::Color((!c.is_empty()).then_some(c))
            }
            _ => return,
        };
        self.set(&q.id, new);
    }

    /// `space`: check or uncheck an item; swap yes and no; the next choice.
    fn toggle(&mut self) {
        match self.cursor() {
            Some(Row::Item(qi, i)) => {
                let Some(q) = self.question(qi).cloned() else {
                    return;
                };
                let Kind::Checks { items } = &q.kind else {
                    return;
                };
                let Some(item) = items.get(i) else { return };
                let mut on = match self.answer(&q.id) {
                    Answer::Checks(v) => v.clone(),
                    _ => Vec::new(),
                };
                if let Some(p) = on.iter().position(|v| *v == item.value) {
                    on.remove(p);
                } else {
                    // Kept in the items' order, so the list reads the same either way.
                    on.push(item.value.clone());
                    on.sort_by_key(|v| items.iter().position(|o| o.value == *v));
                }
                self.set(&q.id, Answer::Checks(on));
            }
            Some(Row::Question(_)) => self.cycle(true),
            Some(Row::Add(_)) => self.edit(),
            _ => {}
        }
    }

    /// `i`: type a text answer or a color; `a` on an entries question: add one.
    fn edit(&mut self) {
        let Some(row) = self.cursor() else { return };
        let qi = row.question();
        let Some(q) = self.question(qi) else { return };
        let text = match (&q.kind, self.answer(&q.id)) {
            (Kind::Text { .. }, Answer::Text(t)) => t.clone(),
            (Kind::Color { .. }, Answer::Color(Some(c))) => c.clone(),
            (Kind::Text { .. } | Kind::Color { .. } | Kind::Entries { .. }, _) => String::new(),
            _ => return,
        };
        self.input = Some(Input {
            question: qi,
            field: 0,
            taken: Vec::new(),
            text,
        });
    }

    /// `x`: drop a new entry (nothing was written yet).
    fn remove(&mut self) {
        let Some(Row::Entry(qi, i)) = self.cursor() else {
            return;
        };
        let Some(q) = self.question(qi).cloned() else {
            return;
        };
        if let Answer::Entries(mut e) = self.answer(&q.id).clone() {
            if i < e.len() {
                e.remove(i);
            }
            self.set(&q.id, Answer::Entries(e));
            self.row = self.row.min(self.rows().len().saturating_sub(1));
        }
    }

    fn input_key(&mut self, key: Key) {
        let Some(mut input) = self.input.take() else {
            return;
        };
        match key {
            Key::Esc => return,
            Key::Char(c) => input.text.push(c),
            Key::Backspace => {
                input.text.pop();
            }
            Key::Ctrl('u') => input.text.clear(),
            Key::Enter => {
                if let Some(keep) = self.take(input) {
                    self.input = Some(keep);
                }
                return;
            }
            _ => {}
        }
        self.input = Some(input);
    }

    /// The line typed, on Enter. Returns the input to keep open: an entry's next
    /// field, or a value refused (with the reason in the status).
    fn take(&mut self, mut input: Input) -> Option<Input> {
        let q = self.question(input.question)?.clone();
        let text = input.text.trim().to_owned();
        match &q.kind {
            Kind::Text { one_word } => {
                if text.is_empty() {
                    return None;
                }
                if *one_word && text.split_whitespace().count() != 1 {
                    self.status = Some("one key, no spaces".to_owned());
                    return Some(input);
                }
                self.set(&q.id, Answer::Text(text));
                None
            }
            Kind::Color { .. } => {
                if text.is_empty() {
                    return None;
                }
                if let Err(e) = text.parse::<tde_core::Color>() {
                    self.status = Some(e.to_string());
                    return Some(input);
                }
                self.set(&q.id, Answer::Color(Some(text)));
                None
            }
            Kind::Entries { fields } => {
                if text.is_empty() {
                    self.status = Some(format!("{} cannot be empty", fields[input.field]));
                    return Some(input);
                }
                input.taken.push(text);
                input.text.clear();
                input.field += 1;
                if input.field < fields.len() {
                    return Some(input);
                }
                let mut e = match self.answer(&q.id) {
                    Answer::Entries(e) => e.clone(),
                    _ => Vec::new(),
                };
                e.push(input.taken);
                self.set(&q.id, Answer::Entries(e));
                // The cursor stays on "add one", now a row further down.
                self.row += 1;
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            sections: vec![
                Section {
                    name: "multiplexer".into(),
                    arg: "multiplexer".into(),
                    title: "MULTIPLEXER".into(),
                    intro: vec![],
                    questions: vec![
                        Question::new(
                            "default_mux",
                            "multiplexer",
                            Kind::Choice {
                                options: vec![Opt::new("tmux", "found"), Opt::new("zellij", "")],
                            },
                            Answer::Pick("tmux".into()),
                        )
                        .short(""),
                    ],
                    outro: vec![],
                },
                Section {
                    name: "agent hooks".into(),
                    arg: "hooks".into(),
                    title: "AGENT HOOKS".into(),
                    intro: vec![],
                    questions: vec![Question::new(
                        "hooks",
                        "install them for",
                        Kind::Checks {
                            items: vec![Opt::new("claude", ""), Opt::new("pi", "")],
                        },
                        Answer::Checks(vec![]),
                    )],
                    outro: vec![],
                },
                Section {
                    name: "groups".into(),
                    arg: "groups".into(),
                    title: "GROUPS".into(),
                    intro: vec![],
                    questions: vec![
                        Question::new(
                            "prefix",
                            "prefix",
                            Kind::Text { one_word: true },
                            Answer::Text("C-b".into()),
                        ),
                        Question::new(
                            "groups",
                            "new groups",
                            Kind::Entries {
                                fields: vec!["name".into(), "directories".into()],
                            },
                            Answer::Entries(vec![]),
                        ),
                        Question::new(
                            "theme.accent",
                            "accent",
                            Kind::Color {
                                choices: vec![String::new(), "red".into(), "blue".into()],
                                default: tde_core::Color::Ansi(5),
                                follows: None,
                            },
                            Answer::Color(None),
                        ),
                    ],
                    outro: vec![],
                },
            ],
        }
    }

    fn keys(c: &mut Configure, s: &str) {
        for ch in s.chars() {
            c.key(match ch {
                '\n' => Key::Enter,
                '\x1b' => Key::Esc,
                '\t' => Key::Tab,
                'U' => Key::Ctrl('u'),
                ch => Key::Char(ch),
            });
        }
    }

    struct Echo;
    impl Drafter for Echo {
        fn preview(&self, answers: &Answers) -> Preview {
            Preview {
                diff: answers
                    .iter()
                    .map(|(k, v)| format!("+{k}: {v:?}"))
                    .collect(),
                ..Preview::default()
            }
        }
    }

    #[test]
    fn starts_at_every_default_on_the_first_section() {
        let c = Configure::new(form(), false);
        assert_eq!(c.answer("default_mux"), &Answer::Pick("tmux".into()));
        assert_eq!(c.section_index(), 0);
        assert_eq!(c.steps(), 4);
        assert_eq!(c.summary(0), "tmux (found)");
    }

    #[test]
    fn summaries_add_a_choices_note_leave_quiet_defaults_out_and_sum_up_colors() {
        let mut f = form();
        f.sections[2].questions[0] = f.sections[2].questions[0]
            .clone()
            .short("")
            .quiet_at(Answer::Text("C-b".into()));
        let mut c = Configure::new(f, false);
        // zellij has no note; the prefix at C-b is not said; one color, unset.
        keys(&mut c, "l");
        assert_eq!(c.summary(0), "zellij");
        assert_eq!(c.summary(2), "terminal colors");
        keys(&mut c, "3iUC-a\n");
        assert_eq!(c.summary(2), "terminal colors, C-a");
        keys(&mut c, "GiUcolor208\n");
        assert_eq!(c.summary(2), "256 colors, C-a");
        keys(&mut c, "iU#102030\n");
        assert_eq!(c.summary(2), "RGB, C-a");
        // A color named among the 16 still reads as terminal colors.
        keys(&mut c, "iUred\n");
        assert_eq!(c.summary(2), "terminal colors, C-a");
        // A section with no questions has nothing yet.
        let mut empty = form();
        empty.sections[1].questions.clear();
        assert_eq!(Configure::new(empty, false).summary(1), "nothing yet");
    }

    #[test]
    fn answers_persist_across_sections_and_b_goes_back() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "l\n");
        assert_eq!(c.section_index(), 1);
        assert!(c.is_done(0));
        keys(&mut c, " j \n");
        assert_eq!(
            c.answer("hooks"),
            &Answer::Checks(vec!["claude".into(), "pi".into()])
        );
        keys(&mut c, "bb");
        assert_eq!(c.section_index(), 0);
        assert_eq!(c.answer("default_mux"), &Answer::Pick("zellij".into()));
        assert_eq!(
            c.answer("hooks"),
            &Answer::Checks(vec!["claude".into(), "pi".into()])
        );
        // A digit jumps to any section, the review included.
        keys(&mut c, "4");
        assert!(c.section().is_none());
        keys(&mut c, "w");
        assert_eq!(c.outcome(), Outcome::Write);
    }

    #[test]
    fn zero_goes_to_the_review_however_many_sections() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "0");
        assert!(c.section().is_none());
        assert_eq!(c.section_index(), c.steps() - 1);
        keys(&mut c, "b1");
        assert_eq!(c.section_index(), 0);
    }

    #[test]
    fn the_section_list_opens_any_section() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "\tjj\n");
        assert_eq!(c.section_index(), 2);
        assert_eq!(c.focus(), Focus::Questions);
        keys(&mut c, "\t\x1b");
        assert_eq!(c.focus(), Focus::Questions);
    }

    #[test]
    fn text_is_typed_and_a_key_takes_no_spaces() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "3i");
        assert!(c.input().is_some());
        c.key(Key::Ctrl('u'));
        keys(&mut c, "C a\n");
        assert!(c.status().is_some_and(|s| s.contains("one key")));
        c.key(Key::Ctrl('u'));
        keys(&mut c, "C-a\n");
        assert_eq!(c.answer("prefix"), &Answer::Text("C-a".into()));
        // Esc drops what was typed.
        keys(&mut c, "ixyz\x1b");
        assert_eq!(c.answer("prefix"), &Answer::Text("C-a".into()));
    }

    #[test]
    fn an_entry_is_typed_field_by_field_and_can_be_removed() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "3ja");
        keys(&mut c, "work\n~/work, ~/clients\n");
        assert_eq!(
            c.answer("groups"),
            &Answer::Entries(vec![vec!["work".into(), "~/work, ~/clients".into()]])
        );
        assert_eq!(c.cursor(), Some(Row::Add(1)));
        keys(&mut c, "kx");
        assert_eq!(c.answer("groups"), &Answer::Entries(vec![]));
    }

    #[test]
    fn a_color_cycles_through_its_choices_or_is_typed_and_checked() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "3G");
        assert_eq!(c.cursor(), Some(Row::Question(2)));
        keys(&mut c, "l");
        assert_eq!(c.answer("theme.accent"), &Answer::Color(Some("red".into())));
        keys(&mut c, "hh");
        assert_eq!(
            c.answer("theme.accent"),
            &Answer::Color(Some("blue".into()))
        );
        keys(&mut c, "i");
        c.key(Key::Ctrl('u'));
        keys(&mut c, "nope\n");
        assert!(c.status().is_some_and(|s| s.contains("invalid color")));
        c.key(Key::Ctrl('u'));
        keys(&mut c, "color208\n");
        assert_eq!(
            c.answer("theme.accent"),
            &Answer::Color(Some("color208".into()))
        );
    }

    #[test]
    fn the_preview_is_asked_again_only_after_a_change() {
        let mut c = Configure::new(form(), false);
        c.refresh(&Echo);
        let first = c.preview().map(|p| p.diff.clone());
        c.refresh(&Echo);
        assert_eq!(c.preview().map(|p| p.diff.clone()), first);
        keys(&mut c, "l");
        c.refresh(&Echo);
        assert_ne!(c.preview().map(|p| p.diff.clone()), first);
    }

    #[test]
    fn q_quits_and_a_dry_run_review_only_finishes() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "q");
        assert_eq!(c.outcome(), Outcome::Quit);
        let mut c = Configure::new(form(), true);
        keys(&mut c, "4w");
        assert_eq!(c.outcome(), Outcome::DryRunReviewed);
        let mut c = Configure::new(form(), false);
        keys(&mut c, "4\n");
        assert_eq!(c.outcome(), Outcome::Asking);
        keys(&mut c, "n");
        assert_eq!(c.outcome(), Outcome::Skip);
    }

    #[test]
    fn help_takes_the_keys_until_closed() {
        let mut c = Configure::new(form(), false);
        keys(&mut c, "?q");
        assert!(!c.help_open());
        assert_eq!(c.outcome(), Outcome::Asking);
    }
}
