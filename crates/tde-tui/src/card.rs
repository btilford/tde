//! The inline card of a blocked agent (Surfaces 2, decision 37), shared by the nav
//! and the portal so both answer an agent the same way, and safely.
//!
//! - [`card`] reads the question from the status message, [`parse_choices`] the
//!   numbered answers from the agent's screen.
//! - [`Answers`] holds the choices read for each (agent, message), the choice waiting
//!   for its second press, and the quiet spell after a send. A choice read for one
//!   message is never offered for the next.
//! - [`Recheck`] is the send guard: right before a send, the agent's state is read
//!   again on a worker, past every cache, with a deadline. Nothing is sent unless it
//!   is still blocked on the same message, and the UI never waits for the read.
//! - [`edit`] and [`clean_paste`] are the one-line reply: a paste is text for the
//!   line, never keys.
//!
//! Nothing here talks to a multiplexer: the surfaces' loops send what comes out.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tde_core::ItemId;

use crate::keys::Key;

/// What kind of question a blocked agent asks, from its block kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// A tool or command needs approval: numbered choices.
    Approval,
    /// A question to answer in words: `r` replies.
    Question,
    /// A password, login or token: answered in the pane only, never typed by tde.
    Secret,
}

/// One answer on a card, as the agent's own prompt numbers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The digit that answers it.
    pub key: char,
    /// What the prompt says.
    pub label: String,
    /// Whether the answer is anything but a plain yes or no: "always", "don't ask
    /// again", "allow all edits during this session". It needs a second press.
    pub persists: bool,
    /// What the card shows, never the same as another choice's: `Yes`,
    /// `Session (2×)`, `Always (2×)`, `No`.
    pub short: String,
}

impl Choice {
    /// The short form a card shows ([`Choice::short`] as stored).
    pub fn short(&self) -> String {
        self.short.clone()
    }

    /// What was sent, for the status line: the short form, lower case, without the
    /// two-press mark, and the yes a lasting short form leaves out said again
    /// (`yes, always`, `yes, session`, `no`).
    pub fn said(&self) -> String {
        let s = self.short.trim_end_matches(" (2×)").to_lowercase();
        if self.persists && !s.contains(',') && first_word(&self.label).eq_ignore_ascii_case("yes")
        {
            format!("yes, {s}")
        } else {
            s
        }
    }
}

/// The first word of a label, capitalised, without its punctuation.
fn first_word(label: &str) -> String {
    let w: String = label
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '-')
        .collect();
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Whether a choice is a plain yes or a no: the only answers one press may send.
/// Anything else (always, for the session, for the project, all edits, or words
/// tde does not know) lasts or may last, so it takes two.
fn plain(label: &str) -> bool {
    let l = label.trim().to_lowercase();
    let lasting = [
        "always",
        "don't ask",
        "do not ask",
        "session",
        "all edits",
        "allow all",
        "for this project",
        "project",
        "remember",
        "auto",
    ];
    if lasting.iter().any(|w| l.contains(w)) {
        return false;
    }
    let bare = l.trim_end_matches(['.', '!']);
    bare == "yes"
        || bare == "y"
        || bare == "no"
        || bare == "n"
        || l.starts_with("no,")
        || l.starts_with("no ")
}

/// The short forms of a prompt's choices, made distinct. One rule for every agent:
/// a plain answer is its first word (`Yes`, `No`); a lasting one is named by how it
/// lasts, `Always (2×)`, `Session (2×)`, `Project (2×)`, `All edits (2×)`, with its
/// first word before it only when that is not a yes (`No, always (2×)`). A lasting
/// answer tde has no name for says its first words (`Yes, trust it (2×)`).
fn shorts(labels: &[(String, bool)]) -> Vec<String> {
    let mut out: Vec<String> = labels
        .iter()
        .map(|(label, persists)| {
            if !persists {
                return first_word(label);
            }
            let l = label.to_lowercase();
            let how = if l.contains("always") || l.contains("don't ask") || l.contains("do not ask")
            {
                Some("always")
            } else if l.contains("session") {
                Some("session")
            } else if l.contains("project") {
                Some("project")
            } else if l.contains("all edits") || l.contains("allow all") {
                Some("all edits")
            } else {
                None
            };
            let first = first_word(label);
            let word = first.to_lowercase();
            let word = word.trim_end_matches([',', '.']);
            // No word (`→ Always allow`), a yes, or a first word that is how it
            // lasts, the whole word (`Always`; never `S` for `session`).
            let bare = |how: &str| {
                word.is_empty()
                    || first.eq_ignore_ascii_case("yes")
                    || how.split(' ').next() == Some(word)
            };
            match how {
                Some(how) if bare(how) => format!("{} (2×)", capitalized(how)),
                Some(how) => format!("{first}, {how} (2×)"),
                None => {
                    let words: Vec<&str> = label.split_whitespace().take(3).collect();
                    format!("{} (2×)", words.join(" ").trim_end_matches([',', '.']))
                }
            }
        })
        .collect();
    // Two the same: say more of the label until they differ.
    for i in 0..out.len() {
        for j in 0..out.len() {
            if i != j && out[i] == out[j] {
                let words: Vec<&str> = labels[j].0.split_whitespace().take(4).collect();
                let mark = if labels[j].1 { " (2×)" } else { "" };
                out[j] = format!("{}{mark}", words.join(" ").trim_end_matches(','));
            }
        }
    }
    out
}

/// `s` with its first letter upper case.
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// A blocked agent's inline card: the question and its choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The kind.
    pub kind: CardKind,
    /// The question.
    pub question: String,
    /// The numbered answers the agent's prompt shows, when they were read from its
    /// pane; empty until then, and for a question or a secret.
    pub choices: Vec<Choice>,
}

/// The card of a status message as the status machine writes it, `<kind>: <text>`.
/// The choices are not in the message: [`parse_choices`] reads them off the pane.
/// A question is answered with `r`; a sudo or auth prompt only in the pane.
pub fn card(message: Option<&str>) -> Card {
    let (kind, rest) = kind_and_text(message);
    // No `?` after a command: it would read as part of it, and it is a glob.
    let question = match (kind, rest.is_empty()) {
        (CardKind::Approval, false) => format!("Allow {rest}"),
        (CardKind::Approval, true) => "Wants approval".to_owned(),
        (CardKind::Secret, _) if rest.is_empty() => "Wants a password".to_owned(),
        (CardKind::Question, true) => "Waiting on you".to_owned(),
        _ => rest.to_owned(),
    };
    Card {
        kind,
        question,
        choices: Vec::new(),
    }
}

/// Whether a status message says what it asks: with no text after its kind, its
/// card's question is a placeholder (`Waiting on you`, `Wants approval`, `Wants a
/// password`).
pub fn says_what(message: Option<&str>) -> bool {
    !kind_and_text(message).1.is_empty()
}

/// A status message's kind and its text.
fn kind_and_text(message: Option<&str>) -> (CardKind, &str) {
    let text = message.unwrap_or("").trim();
    match text.split_once(':') {
        Some((k, rest)) => match k.trim() {
            "approval" => (CardKind::Approval, rest.trim()),
            "clarify" | "input" => (CardKind::Question, rest.trim()),
            "sudo" | "auth" => (CardKind::Secret, rest.trim()),
            _ => (CardKind::Question, text),
        },
        None => match text {
            "approval" => (CardKind::Approval, ""),
            "sudo" | "auth" => (CardKind::Secret, ""),
            _ => (CardKind::Question, text),
        },
    }
}

/// The numbered choices of the prompt at the bottom of a pane's screen: `1. Yes`
/// on lines of their own (a cursor `❯` before one is fine), or several on one line
/// (`1 yes   2 always   3 no`). They must run 1, 2, 3... with at least two; any
/// other screen has none. The answer that lasts is the one that says "always" or
/// "don't ask again".
pub fn parse_choices(screen: &[String]) -> Vec<Choice> {
    // Each line's choices, from the bottom up: the prompt is the last thing shown.
    let mut found: Vec<(char, String)> = Vec::new();
    for line in screen.iter().rev() {
        let mut here = choices_in(line);
        if here.is_empty() {
            if found.is_empty() {
                continue;
            }
            break;
        }
        here.extend(found);
        found = here;
        if found.first().is_some_and(|(k, _)| *k == '1') {
            break;
        }
    }
    let run = found
        .iter()
        .zip('1'..='9')
        .take_while(|((k, _), want)| k == want)
        .count();
    if run < 2 {
        return Vec::new();
    }
    let found: Vec<(char, String, bool)> = found
        .into_iter()
        .take(run)
        .map(|(key, label)| {
            let persists = !plain(&label);
            (key, label, persists)
        })
        .collect();
    let labels: Vec<(String, bool)> = found.iter().map(|(_, l, p)| (l.clone(), *p)).collect();
    found
        .into_iter()
        .zip(shorts(&labels))
        .map(|((key, label, persists), short)| Choice {
            key,
            label,
            persists,
            short,
        })
        .collect()
}

/// The `<digit> <label>` choices on one line.
fn choices_in(line: &str) -> Vec<(char, String)> {
    let t = line.trim().trim_start_matches(['❯', '>', '›', '│', ' ']);
    let chars: Vec<char> = t.chars().collect();
    let mut starts = Vec::new();
    for i in 0..chars.len() {
        let c = chars[i];
        if !('1'..='9').contains(&c) {
            continue;
        }
        // At the start, or after two spaces (or a cursor): a choice, not a number
        // inside a label.
        let lead = i == 0
            || (i >= 2 && chars[i - 1] == ' ' && chars[i - 2] == ' ')
            || (i >= 2 && chars[i - 1] == ' ' && matches!(chars[i - 2], '❯' | '>'));
        let next = chars.get(i + 1).copied();
        let sep = matches!(next, Some('.' | ')' | ' '));
        if lead && sep && chars.get(i + 2).is_some_and(|c| !c.is_ascii_digit()) {
            starts.push(i);
        }
    }
    let mut out = Vec::new();
    for (n, &i) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(chars.len());
        let label: String = chars[i + 1..end]
            .iter()
            .collect::<String>()
            .trim_start_matches(['.', ')'])
            .trim()
            .trim_start_matches(['❯', '>'])
            .trim()
            .to_owned();
        if label.is_empty() {
            return Vec::new();
        }
        out.push((chars[i], label));
    }
    out
}

/// What an agent is blocked on, as the status log says: the message and when the
/// block began (its last event). Two blocks with the same text are told apart by
/// the time: an agent answered in its pane that asks the same thing again is a new
/// question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    /// The status message, `approval: Bash: ...`.
    pub message: Option<String>,
    /// When, in seconds since the Unix epoch.
    pub since: Option<i64>,
}

/// What a choice or a reply answers: the agent and what it was blocked on when the
/// card was drawn. A send goes out only while a fresh read still says the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    /// The agent.
    pub agent: ItemId,
    /// Its status message then.
    pub message: Option<String>,
    /// When that block began: a fresh read must say the same time too.
    pub since: Option<i64>,
}

/// What the multiplexer can do for a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    /// It types a key with no Enter (`tmux send-keys -l`, `rex send`): digits
    /// answer. Without it a card says "answer in the pane".
    pub keys: bool,
    /// It types a line then Enter into a pane that may not have focus: `r` replies.
    /// Not in zellij yet.
    pub reply: bool,
}

impl Default for Reach {
    fn default() -> Self {
        Self {
            keys: true,
            reply: true,
        }
    }
}

/// What a digit on a card came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Press {
    /// Not an answer here: the card asks no numbered question.
    NotACard,
    /// Right after a send: part of a paste or a burst, never an answer.
    Quiet,
    /// The choices are not known for the message asked now: answer in the pane.
    Unknown,
    /// The card has no such choice.
    NoSuch,
    /// It lasts (or was clicked): press it again to send.
    Armed(Choice),
    /// The same digit again within [`REPEAT`] of the last press of it: a held key's
    /// auto-repeat or a bounce, not a second thought. Still armed, and the window
    /// starts again.
    TooSoon(Choice),
    /// Send this.
    Send(Choice),
}

/// What a choice waiting for its second press shows in its place: its own label,
/// then what to do, `2 Always · press again`.
pub fn press_again(choice: &Choice) -> String {
    format!(
        "{} {} · press again",
        choice.key,
        choice.short.trim_end_matches(" (2×)")
    )
}

/// How long after a send digits are not taken as answers.
const QUIET: Duration = Duration::from_millis(500);

/// The quiet a choice that lasts needs before its second press: a press of the same
/// digit within this of the last one is a repeat (a held key repeats every ~30 ms
/// after ~500-660 ms), restarts the window and never confirms.
pub const REPEAT: Duration = Duration::from_millis(750);

/// How long an armed choice waits for its second press; past it a press arms again.
pub const ARMED_FOR: Duration = Duration::from_secs(10);

/// Why `r` may not reply on a card, if it may not.
pub fn no_reply(c: &Card, read: bool) -> Option<&'static str> {
    match c.kind {
        CardKind::Secret => Some("answer a password or login in the pane"),
        // A line and Enter into a numbered menu picks an answer: never from a reply.
        CardKind::Approval => Some("answer with a digit, or in the pane"),
        // Not read yet: it may be a menu. When in doubt, no free text.
        CardKind::Question if !read => Some("still reading its screen: nothing typed"),
        CardKind::Question => None,
    }
}

/// The armed choice: which agent, the message it was armed on, the digit, the
/// choices then, when it was armed and when its digit was last pressed.
#[derive(Debug, Clone)]
struct Armed {
    agent: ItemId,
    message: Option<String>,
    key: char,
    choices: Vec<Choice>,
    at: Instant,
    last: Instant,
}

/// The answers state both surfaces share: the choices read for each agent, keyed by
/// the message they were read for, the choice waiting for its second press, and the
/// quiet spell after a send.
#[derive(Debug, Clone, Default)]
pub struct Answers {
    choices: HashMap<ItemId, (Option<String>, Vec<Choice>)>,
    armed: Option<Armed>,
    quiet_until: Option<Instant>,
}

impl Answers {
    /// The choices read off `agent`'s screen while it was blocked on `message`. A
    /// choice armed on another message, or on other choices, is dropped.
    pub fn set_choices(&mut self, agent: &ItemId, message: Option<String>, choices: Vec<Choice>) {
        if self
            .armed
            .as_ref()
            .is_some_and(|a| &a.agent == agent && (a.message != message || a.choices != choices))
        {
            self.armed = None;
        }
        self.choices.insert(agent.clone(), (message, choices));
    }

    /// Whether `agent`'s screen was read while it was blocked on `message` (none
    /// found counts).
    pub fn read(&self, agent: &ItemId, message: Option<&str>) -> bool {
        self.choices
            .get(agent)
            .is_some_and(|(m, _)| m.as_deref() == message)
    }

    /// The card of `agent` blocked on `message`, with the choices read for that
    /// message only. Choices read for another message are not its: it has none. A
    /// question whose screen shows a numbered menu is answered like an approval.
    pub fn card_of(&self, agent: &ItemId, message: Option<&str>) -> Card {
        let mut c = card(message);
        if c.kind != CardKind::Secret
            && let Some((m, ch)) = self.choices.get(agent)
            && m.as_deref() == message
            && !ch.is_empty()
        {
            c.kind = CardKind::Approval;
            c.choices.clone_from(ch);
        }
        c
    }

    /// The digit armed on `agent`'s card while blocked on `message`.
    pub fn armed_on(&self, agent: &ItemId, message: Option<&str>) -> Option<char> {
        self.armed
            .as_ref()
            .filter(|a| &a.agent == agent && a.message.as_deref() == message)
            .map(|a| a.key)
    }

    /// The choice waiting for its second press: its agent and digit.
    pub fn armed(&self) -> Option<(&ItemId, char)> {
        self.armed.as_ref().map(|a| (&a.agent, a.key))
    }

    /// Drop the choice waiting for its second press. Whether there was one.
    pub fn disarm(&mut self) -> bool {
        self.armed.take().is_some()
    }

    /// A send just went out: digits are not answers for a moment.
    pub fn quiet(&mut self) {
        self.quiet_until = Some(Instant::now() + QUIET);
    }

    /// An answer went to `agent`: its choices are forgotten, so the next digit needs
    /// a screen read after this one, and digits rest for a moment.
    pub fn sent(&mut self, agent: &ItemId) {
        self.choices.remove(agent);
        self.armed = None;
        self.quiet();
    }

    /// The digit `d` on `agent`'s card while it is blocked on `message`. A choice that
    /// lasts, and any choice by click, takes the same digit twice, on the same
    /// message and the same choices, after [`REPEAT`] of quiet and within
    /// [`ARMED_FOR`] of the first. A held key never confirms.
    pub fn press(
        &mut self,
        agent: &ItemId,
        message: Option<&str>,
        d: char,
        clicked: bool,
    ) -> Press {
        if self.quiet_until.is_some_and(|t| Instant::now() < t) {
            return Press::Quiet;
        }
        if !self.read(agent, message) {
            return if card(message).kind == CardKind::Approval {
                Press::Unknown
            } else {
                Press::NotACard
            };
        }
        let c = self.card_of(agent, message);
        if c.kind != CardKind::Approval {
            return Press::NotACard;
        }
        if c.choices.is_empty() {
            return Press::Unknown;
        }
        let Some(choice) = c.choices.iter().find(|x| x.key == d).cloned() else {
            return Press::NoSuch;
        };
        let armed = self.armed.as_ref().filter(|a| {
            &a.agent == agent
                && a.message.as_deref() == message
                && a.key == d
                && a.choices == c.choices
        });
        if choice.persists || clicked {
            let now = Instant::now();
            match armed {
                Some(a) if a.last.elapsed() < REPEAT => {
                    if let Some(a) = self.armed.as_mut() {
                        a.last = now;
                    }
                    return Press::TooSoon(choice);
                }
                Some(a) if a.at.elapsed() <= ARMED_FOR => {}
                _ => {
                    self.armed = Some(Armed {
                        agent: agent.clone(),
                        message: message.map(str::to_owned),
                        key: d,
                        choices: c.choices.clone(),
                        at: now,
                        last: now,
                    });
                    return Press::Armed(choice);
                }
            }
        }
        self.armed = None;
        Press::Send(choice)
    }
}

/// What a card can do now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Waiting on you.
    Open,
    /// Its screen is being read: the choices, or whether it shows a menu.
    Reading,
    /// Its screen could not be read (it failed or timed out): whether it shows a
    /// menu is unknown, so it takes neither a digit nor a reply here.
    Unread,
    /// An answer is out for its fresh read: what it sends, `1 Yes` or `reply`.
    Checking(String),
    /// Answered from here: what was sent.
    Answered(String),
    /// A fresh read said it is no longer blocked.
    Gone,
}

/// What a card's hint line depends on.
#[derive(Debug, Clone, Copy)]
pub struct HintFor<'a> {
    /// The card.
    pub card: &'a Card,
    /// What it can do now.
    pub phase: &'a Phase,
    /// What the multiplexer can type.
    pub reach: Reach,
    /// A choice waits for its second press.
    pub armed: bool,
    /// Typed keys go to a search, not the card: `esc` first.
    pub insert: bool,
    /// The reply line is open.
    pub replying: bool,
    /// The key that jumps to the pane, and the one that replies.
    pub keys: (&'a str, &'a str),
}

/// The hint under a card, most needed first, shared by the nav and the portal so
/// both say the same thing in the same order: `1-3 answer · ⏎ jump`,
/// `r reply · ⏎ jump`. A numbered menu never offers a reply.
pub fn hint(h: &HintFor<'_>) -> Vec<String> {
    let (jump, reply) = h.keys;
    let jump = format!("{jump} jump");
    let n = h.card.choices.len();
    let keys = if n > 1 {
        format!("1-{n} answer")
    } else {
        "1 answer".to_owned()
    };
    if h.replying {
        return vec!["replying below".to_owned()];
    }
    match h.phase {
        Phase::Checking(what) => {
            return vec![format!("checking {what}…"), "esc cancel".to_owned()];
        }
        Phase::Unread => return vec!["answer in the pane".to_owned(), jump],
        Phase::Answered(a) => return vec![format!("✓ sent {a}"), jump],
        Phase::Gone => return vec!["no longer blocked".to_owned(), jump],
        Phase::Reading => return vec!["⋯ reading its screen".to_owned(), jump],
        Phase::Open => {}
    }
    if h.armed {
        return vec!["esc cancel".to_owned()];
    }
    match h.card.kind {
        CardKind::Secret => vec!["answer in the pane".to_owned(), jump],
        CardKind::Approval if h.card.choices.is_empty() || !h.reach.keys => {
            vec!["answer in the pane".to_owned(), jump]
        }
        CardKind::Approval if h.insert => vec![format!("esc, then {keys}")],
        CardKind::Approval => vec![keys, jump],
        CardKind::Question if !h.reach.reply => vec!["reply not supported yet".to_owned(), jump],
        CardKind::Question if h.insert => vec![format!("esc, then {reply} reply")],
        CardKind::Question => vec![format!("{reply} reply"), jump],
    }
}

/// An edit of the one-line reply: a character, backspace, `C-u`. Whether `key` was
/// one.
pub fn edit(text: &mut String, key: Key) -> bool {
    match key {
        Key::Char(c) => {
            text.push(c);
            true
        }
        Key::Backspace => {
            text.pop();
            true
        }
        Key::Ctrl('u') => {
            text.clear();
            true
        }
        _ => false,
    }
}

/// A paste as text for a line: CR, LF and tab become spaces, other control
/// characters go, so a pasted Enter never sends and nothing after it becomes a key.
/// Also whether it had more than one line.
pub fn clean_paste(text: &str) -> (String, bool) {
    let clean: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control())
        .collect();
    (
        clean.trim_end_matches(' ').to_owned(),
        text.contains(['\r', '\n']),
    )
}

/// Whether a screen line is a numbered choice line (`1. Yes`, `1 yes   2 no`): the
/// card shows those itself, so a preview of the same screen leaves them out.
pub fn is_choice_line(line: &str) -> bool {
    !choices_in(line).is_empty()
}

/// What a fresh read of an agent says: `Ok(Some(block))` while it is blocked,
/// `Ok(None)` when it is not, `Err` when it cannot say.
pub type Read = Result<Option<Blocked>, String>;

/// Reads what an agent is blocked on now, past every cache.
pub type BlockedOn = Arc<dyn Fn(&ItemId) -> Read + Send + Sync>;

/// How long a fresh read may take before nothing is sent.
pub const RECHECK: Duration = Duration::from_secs(2);

/// What the fresh read said about the agent a send answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Still blocked on the same message, since the same time: send.
    Same,
    /// Blocked on something else now, or on the same text asked again.
    Moved(Blocked),
    /// Not blocked any more.
    Gone,
    /// The read failed.
    Failed(String),
    /// The read did not come back in time.
    Late,
    /// Blocked now, when it was not as the line was typed: a send would answer an
    /// ask nobody saw.
    Asking(Blocked),
}

impl Verdict {
    /// Why nothing was sent to `who`, for the status line, the outcome first;
    /// `None` for [`Verdict::Same`].
    pub fn refusal(&self, who: &str) -> Option<String> {
        match self {
            Self::Same => None,
            Self::Moved(_) => Some(format!("nothing sent · {who} is asking something else now")),
            Self::Gone => Some(format!("nothing sent · {who} is no longer blocked")),
            Self::Failed(e) => Some(format!("nothing sent · {e}")),
            Self::Late => Some(format!("nothing sent · {who} did not read in time")),
            Self::Asking(_) => Some(format!("nothing sent · {who} is asking something now")),
        }
    }
}

/// What a fresh read says of the ask `guard` answers: [`Verdict::Same`] only while
/// the agent is still blocked on the same message, since the same time. The one test
/// every send guard makes: the nav's and the portal's cards, and `:send`.
pub fn verdict(guard: &Guard, read: Read) -> Verdict {
    match read {
        Ok(Some(b)) if b.message == guard.message && b.since == guard.since => Verdict::Same,
        Ok(Some(b)) => Verdict::Moved(b),
        Ok(None) => Verdict::Gone,
        Err(e) => Verdict::Failed(e),
    }
}

/// What a send to an agent expects of it, as it was when the line was typed: read
/// again right before the send, and sent to only while it still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Blocked on this ask: the send answers it.
    Blocked(Guard),
    /// Not blocked: the send is a line typed to it, and must not answer an ask that
    /// came up since.
    Free(ItemId),
}

impl Expect {
    /// The agent it is about.
    pub const fn agent(&self) -> &ItemId {
        match self {
            Self::Blocked(g) => &g.agent,
            Self::Free(a) => a,
        }
    }

    /// What a fresh read says of it: [`Verdict::Same`] only while the agent is as it
    /// was. A blocked one goes through [`verdict`]; a free one must still be free.
    pub fn verdict(&self, read: Read) -> Verdict {
        match (self, read) {
            (Self::Blocked(g), read) => verdict(g, read),
            (Self::Free(_), Ok(None)) => Verdict::Same,
            (Self::Free(_), Ok(Some(b))) => Verdict::Asking(b),
            (Self::Free(_), Err(e)) => Verdict::Failed(e),
        }
    }
}

/// A send waiting for its agent's fresh read. Started by [`Recheck::start`] on a
/// worker; [`Recheck::poll`] never waits.
pub struct Recheck<R> {
    rx: Receiver<Read>,
    guard: Guard,
    req: R,
    at: Instant,
    deadline: Duration,
}

impl<R> std::fmt::Debug for Recheck<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recheck")
            .field("guard", &self.guard)
            .finish_non_exhaustive()
    }
}

impl<R> Recheck<R> {
    /// Read `guard`'s agent again through `read`, on a worker, for `req`.
    pub fn start(read: &BlockedOn, guard: Guard, req: R) -> Self {
        Self::with_deadline(read, guard, req, RECHECK)
    }

    /// [`Recheck::start`] with its own deadline, for tests.
    pub fn with_deadline(read: &BlockedOn, guard: Guard, req: R, deadline: Duration) -> Self {
        let read = Arc::clone(read);
        let agent = guard.agent.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read(&agent));
        });
        Self {
            rx,
            guard,
            req,
            at: Instant::now(),
            deadline,
        }
    }

    /// The guard it checks.
    pub const fn guard(&self) -> &Guard {
        &self.guard
    }

    /// The verdict and the request, once the read is back or late; `Err(self)` while
    /// it is still out.
    ///
    /// # Errors
    /// `self` again while the read is out and not yet late.
    pub fn poll(self) -> Result<(R, Guard, Verdict), Self> {
        let verdict = match self.rx.try_recv() {
            Ok(read) => verdict(&self.guard, read),
            Err(TryRecvError::Empty) if self.at.elapsed() < self.deadline => return Err(self),
            Err(_) => Verdict::Late,
        };
        Ok((self.req, self.guard, verdict))
    }
}

#[cfg(test)]
mod tests;
