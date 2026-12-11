//! What a done or stalled agent last said, from its conversation rather than its
//! pane (story tde-nav-last-from-conversation).
//!
//! A pane's screen is the agent's answer plus whatever its harness draws around it:
//! status lines, plugin lines, gauges, dialogs and the user's own prompt. The
//! conversation store holds the answer alone. [`links`] finds each running agent's
//! conversation:
//!
//! 1. **By id.** The session id from the agent's hook events names it exactly. An id
//!    that names no conversation the stores list is left unlinked: any other
//!    conversation is by definition the wrong one.
//! 2. **By directory.** With no id, the newest conversation of the agent's program
//!    whose directory is the agent's pane's, and only one that changed after the
//!    agent started. A conversation whose session the status log knows for any
//!    agent, running or not, is never a candidate: it is that agent's. Two such
//!    conversations, or one that two agents would both take, is
//!    [`Link::Ambiguous`]: the nav shows nothing rather than the wrong text.
//!
//! An agent with no conversation keeps the pane scrape ([`crate::nav::last_lines`]).
//! Pure: the sources hand in [`Run`]s and [`Talk`]s, read on their worker.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use tde_core::ItemId;

/// A running agent, as the status log knows it: what its conversation is found by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    /// The program: `claude`, `opencode`, `pi`.
    pub program: String,
    /// Its session id, from its hook events.
    pub session: Option<String>,
    /// The directory its pane runs in.
    pub cwd: Option<String>,
    /// When it started, seconds since the Unix epoch.
    pub started: Option<i64>,
}

/// A saved conversation, as much of it as the nav needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Talk {
    /// The program that saved it.
    pub program: String,
    /// The program's id for it: what a hook reports as the session id.
    pub session: String,
    /// The directories it ran in: its working directory and its repo's root.
    pub dirs: Vec<String>,
    /// Its last activity, seconds since the Unix epoch.
    pub last_active: Option<i64>,
    /// Its last assistant message, on one line: its head, or all of it.
    pub said: Option<String>,
    /// How that message ends, when [`Talk::said`] is only its head.
    pub said_tail: Option<String>,
}

/// How an agent was linked to its conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Its session id names this conversation.
    Exact(usize),
    /// The only conversation of its program in its directory since it started.
    Newest(usize),
    /// More than one could be its: none is shown.
    Ambiguous,
    /// None is known: the pane scrape stands.
    Unlinked,
}

/// What a row shows of an agent's conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// Its last assistant message, cleaned ([`clean`]): its head, and its ending
    /// when the head is not all of it.
    Text(crate::peek::Words),
    /// Its conversation is known but says nothing to show, or which one is not
    /// certain: the row shows nothing, never a pane scrape.
    Nothing,
}

/// A directory without its trailing separators, for comparing.
fn dir(d: &str) -> &str {
    let t = d.trim_end_matches(['/', '\\']);
    if t.is_empty() { d } else { t }
}

/// The candidates for `run` by directory: its program's conversations in its pane's
/// directory that changed after it started (strictly: a conversation last active in
/// the second it started may be the one before it), not another agent's by id.
fn by_dir(run: &Run, talks: &[Talk], taken: &[usize]) -> Vec<usize> {
    let (Some(cwd), Some(started)) = (run.cwd.as_deref(), run.started) else {
        return Vec::new();
    };
    let cwd = dir(cwd);
    talks
        .iter()
        .enumerate()
        .filter(|(i, t)| {
            t.program == run.program
                && !taken.contains(i)
                && t.dirs.iter().any(|d| dir(d) == cwd)
                && t.last_active.is_some_and(|at| at > started)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Each agent's link to its conversation in `talks` ([`Link`]). `known` is every
/// `(program, session id)` the status log holds, in any phase and with or without a
/// pane: those conversations are their own agents', never guessed for another.
pub fn links(
    runs: &BTreeMap<ItemId, Run>,
    talks: &[Talk],
    known: &BTreeSet<(String, String)>,
) -> BTreeMap<ItemId, Link> {
    let mut out = BTreeMap::new();
    let mut taken: Vec<usize> = talks
        .iter()
        .enumerate()
        .filter(|(_, t)| known.contains(&(t.program.clone(), t.session.clone())))
        .map(|(i, _)| i)
        .collect();
    for (id, run) in runs {
        let Some(session) = &run.session else {
            continue;
        };
        let found = talks
            .iter()
            .position(|t| t.program == run.program && &t.session == session);
        out.insert(id.clone(), found.map_or(Link::Unlinked, Link::Exact));
        taken.extend(found);
    }
    let mut guessed: HashMap<usize, usize> = HashMap::new();
    let mut guesses = Vec::new();
    for (id, run) in runs.iter().filter(|(_, r)| r.session.is_none()) {
        let link = match by_dir(run, talks, &taken).as_slice() {
            [] => Link::Unlinked,
            [one] => {
                *guessed.entry(*one).or_default() += 1;
                Link::Newest(*one)
            }
            _ => Link::Ambiguous,
        };
        guesses.push((id.clone(), link));
    }
    for (id, link) in guesses {
        // Two agents in one directory would read the same conversation: it is
        // certain for neither.
        let link = match link {
            Link::Newest(i) if guessed.get(&i).copied().unwrap_or(0) > 1 => Link::Ambiguous,
            l => l,
        };
        out.insert(id, link);
    }
    out
}

/// What each linked agent's row shows ([`Said`]); an agent left out is unlinked.
/// `known` as for [`links`].
pub fn said(
    runs: &BTreeMap<ItemId, Run>,
    talks: &[Talk],
    known: &BTreeSet<(String, String)>,
) -> HashMap<ItemId, Said> {
    links(runs, talks, known)
        .into_iter()
        .filter_map(|(id, link)| {
            let s = match link {
                Link::Exact(i) | Link::Newest(i) => talks[i]
                    .said
                    .as_deref()
                    .map(clean)
                    .filter(|t| !t.is_empty())
                    .map_or(Said::Nothing, |head| {
                        Said::Text(crate::peek::Words {
                            head,
                            tail: talks[i]
                                .said_tail
                                .as_deref()
                                .map(clean)
                                .filter(|t| !t.is_empty()),
                        })
                    }),
                Link::Ambiguous => Said::Nothing,
                Link::Unlinked => return None,
            };
            Some((id, s))
        })
        .collect()
}

/// `text` without the markdown that reads as noise on one line: code fences, table
/// pipes and rules, heading marks and a lone `*` of emphasis. Inline code and
/// `**strong**` keep their marks: the header colors them ([`crate::peek`]).
pub fn clean(text: &str) -> String {
    let unpiped = text.replace('|', " ");
    unpiped
        .split_whitespace()
        .filter(|w| !w.starts_with("```") && !w.starts_with("~~~"))
        // A table's rule (`---`, `:--:`) or a heading's marks (`##`).
        .filter(|w| !(w.len() >= 3 && w.chars().all(|c| matches!(c, '-' | ':' | '=' | '+'))))
        .filter(|w| !w.chars().all(|c| c == '#'))
        .map(|w| {
            // `*italic*` reads as noise; `**strong**` is kept for the header.
            let w = if w.starts_with('*') && !w.starts_with("**") {
                w.trim_start_matches('*')
            } else {
                w
            };
            if w.ends_with('*') && !w.ends_with("**") {
                w.trim_end_matches('*')
            } else {
                w
            }
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The invented conversations of the sample (`--fake`), linked by their session
/// ids: the done docs agent's last answer differs from its pane's, so the nav's
/// pictures show which one it reads, and is long, its outcome at the end; the
/// stalled pi agent's ends in a question; the billing agent's conversation has said
/// nothing yet, so its header says so. Each answer is whole, as its agent wrote
/// it: `tde nav --fake` cuts it as a store's would be. `now` is the sample's clock.
pub fn sample(now: i64) -> (BTreeMap<ItemId, Run>, Vec<Talk>) {
    const DOCS: &str = "ses_3c9d0e1fdocsQx2";
    const CLI: &str = "pi-7a41c2e9-cli";
    const BILLING: &str = "ses_5e2b7a90billQx4";
    let docs = "**Docs are synced.** I checked the `v2` router first, then listed every \
        route it registers and compared each one with the examples in the API guide. Three \
        endpoints had changed shape since the last sync: the invoice list now pages \
        with a cursor, the refund call takes an amount in minor units, and the webhook \
        test sends a signed body. I rewrote their examples, ran each against a local \
        server and fixed two typos on the way. Outcome: all 42 examples pass against \
        the v2 routes, and nothing is left to do.";
    let cli = "The flag parser now reads `--profile` before the subcommand, so `tde \
        --profile work nav` and `tde nav --profile work` agree. The old spelling \
        `--prof` still works and prints a warning once. Tests cover both orders and \
        the warning. The changelog entry is written but not committed, since it \
        names the next version and that is still open. Should I bump the version \
        to 0.4.0 and commit the changelog with it?";
    let mut runs = BTreeMap::new();
    for (agent, program, session, cwd) in [
        ("agent:host-a:%3", "opencode", DOCS, "/path/to/src/api"),
        ("agent:host-a:%12", "pi", CLI, "/path/to/src/cli"),
        (
            "agent:host-a:%7",
            "claude",
            BILLING,
            "/path/to/work/billing",
        ),
    ] {
        runs.insert(
            ItemId::new(agent),
            Run {
                program: program.to_owned(),
                session: Some(session.to_owned()),
                cwd: Some(cwd.to_owned()),
                started: Some(now - 3600),
            },
        );
    }
    let talk = |program: &str, session: &str, cwd: &str, ago: i64, said: &str| Talk {
        program: program.to_owned(),
        session: session.to_owned(),
        dirs: vec![cwd.to_owned()],
        last_active: Some(now - ago),
        said: Some(said.to_owned()),
        said_tail: None,
    };
    let talks = vec![
        talk("opencode", DOCS, "/path/to/src/api", 9 * 60, docs),
        talk("pi", CLI, "/path/to/src/cli", 25 * 60, cli),
        Talk {
            said: None,
            ..talk("claude", BILLING, "/path/to/work/billing", 60, "")
        },
    ];
    (runs, talks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(program: &str, session: Option<&str>, cwd: &str, started: i64) -> Run {
        Run {
            program: program.to_owned(),
            session: session.map(str::to_owned),
            cwd: Some(cwd.to_owned()),
            started: Some(started),
        }
    }

    fn talk(program: &str, session: &str, cwd: &str, at: i64, said: &str) -> Talk {
        Talk {
            program: program.to_owned(),
            session: session.to_owned(),
            dirs: vec![cwd.to_owned()],
            last_active: Some(at),
            said: Some(said.to_owned()),
            said_tail: None,
        }
    }

    fn one(r: Run) -> BTreeMap<ItemId, Run> {
        BTreeMap::from([(ItemId::new("agent:my-host:%1"), r)])
    }

    fn link_of(r: Run, talks: &[Talk]) -> Link {
        links(&one(r), talks, &BTreeSet::new())
            .remove(&ItemId::new("agent:my-host:%1"))
            .expect("a link for the agent")
    }

    #[test]
    fn a_session_id_links_its_conversation_whatever_the_directory() {
        let talks = [
            talk("claude", "s-other", "/path/to/project", 200, "not this"),
            talk("claude", "s-1", "/elsewhere", 50, "this"),
        ];
        let r = run("claude", Some("s-1"), "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Exact(1));
    }

    #[test]
    fn a_session_id_that_names_nothing_is_unlinked_never_guessed() {
        let talks = [talk("claude", "s-other", "/path/to/project", 200, "wrong")];
        let r = run("claude", Some("s-1"), "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Unlinked);
    }

    #[test]
    fn with_no_id_the_one_conversation_in_the_directory_since_start_links() {
        let talks = [
            talk("claude", "old", "/path/to/project", 90, "before it started"),
            talk("claude", "new", "/path/to/project/", 150, "this"),
            talk("opencode", "o", "/path/to/project", 160, "another program"),
            talk("claude", "far", "/path/to/other", 170, "another directory"),
        ];
        let r = run("claude", None, "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Newest(1));
    }

    #[test]
    fn two_conversations_in_the_directory_since_start_are_ambiguous() {
        let talks = [
            talk("claude", "a", "/path/to/project", 150, "one"),
            talk("claude", "b", "/path/to/project", 160, "two"),
        ];
        let r = run("claude", None, "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Ambiguous);
        let s = said(
            &one(run("claude", None, "/path/to/project", 100)),
            &talks,
            &BTreeSet::new(),
        );
        assert_eq!(
            s.get(&ItemId::new("agent:my-host:%1")),
            Some(&Said::Nothing),
            "ambiguous shows nothing, not a pane scrape"
        );
    }

    #[test]
    fn two_agents_in_one_directory_are_ambiguous_for_both() {
        let talks = [talk("claude", "a", "/path/to/project", 150, "one")];
        let runs = BTreeMap::from([
            (
                ItemId::new("agent:my-host:%1"),
                run("claude", None, "/path/to/project", 100),
            ),
            (
                ItemId::new("agent:my-host:%2"),
                run("claude", None, "/path/to/project", 120),
            ),
        ]);
        let l = links(&runs, &talks, &BTreeSet::new());
        assert!(l.values().all(|l| *l == Link::Ambiguous), "{l:?}");
    }

    #[test]
    fn a_conversation_taken_by_id_is_not_guessed_for_another_agent() {
        let talks = [
            talk("claude", "a", "/path/to/project", 150, "agent one's"),
            talk("claude", "b", "/path/to/project", 160, "agent two's"),
        ];
        let runs = BTreeMap::from([
            (
                ItemId::new("agent:my-host:%1"),
                run("claude", Some("a"), "/path/to/project", 100),
            ),
            (
                ItemId::new("agent:my-host:%2"),
                run("claude", None, "/path/to/project", 120),
            ),
        ]);
        let l = links(&runs, &talks, &BTreeSet::new());
        assert_eq!(l[&ItemId::new("agent:my-host:%1")], Link::Exact(0));
        assert_eq!(l[&ItemId::new("agent:my-host:%2")], Link::Newest(1));
    }

    #[test]
    fn nothing_in_the_directory_or_no_start_time_is_unlinked() {
        let talks = [talk("claude", "a", "/path/to/project", 150, "one")];
        let r = run("claude", None, "/path/to/other", 100);
        assert_eq!(link_of(r, &talks), Link::Unlinked);
        let mut r = run("claude", None, "/path/to/project", 100);
        r.started = None;
        assert_eq!(link_of(r, &talks), Link::Unlinked);
        assert!(said(&one(run("claude", None, "/x", 1)), &talks, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn a_linked_conversation_shows_its_text_cleaned_keeping_code_and_strong_or_nothing() {
        let mut talks = [talk(
            "claude",
            "a",
            "/path/to/project",
            150,
            "## Result ```rust fn main() {} ``` | col | val | |---|:--:| **Done** `ok`",
        )];
        let runs = one(run("claude", Some("a"), "/path/to/project", 100));
        assert_eq!(
            said(&runs, &talks, &BTreeSet::new())[&ItemId::new("agent:my-host:%1")],
            Said::Text("Result fn main() {} col val **Done** `ok`".into())
        );
        talks[0].said = None;
        assert_eq!(
            said(&runs, &talks, &BTreeSet::new())[&ItemId::new("agent:my-host:%1")],
            Said::Nothing
        );
    }

    #[test]
    fn a_conversation_last_active_in_the_second_the_agent_started_is_not_its() {
        let talks = [talk(
            "claude",
            "a",
            "/path/to/project",
            100,
            "the one before",
        )];
        let r = run("claude", None, "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Unlinked);
        let talks = [talk("claude", "a", "/path/to/project", 101, "its own")];
        let r = run("claude", None, "/path/to/project", 100);
        assert_eq!(link_of(r, &talks), Link::Newest(0));
    }

    /// A session the status log knows (an ended agent, one with no pane) is that
    /// agent's: an agent with no id never takes its conversation.
    #[test]
    fn a_conversation_the_status_log_knows_is_never_guessed() {
        let talks = [talk(
            "claude",
            "ended-1",
            "/path/to/project",
            150,
            "not mine",
        )];
        let r = run("claude", None, "/path/to/project", 100);
        let known = BTreeSet::from([("claude".to_owned(), "ended-1".to_owned())]);
        let l = links(&one(r), &talks, &known);
        assert_eq!(l[&ItemId::new("agent:my-host:%1")], Link::Unlinked);
        // Another program's session of the same id takes nothing.
        let known = BTreeSet::from([("pi".to_owned(), "ended-1".to_owned())]);
        let r = run("claude", None, "/path/to/project", 100);
        let l = links(&one(r), &talks, &known);
        assert_eq!(l[&ItemId::new("agent:my-host:%1")], Link::Newest(0));
    }

    #[test]
    fn clean_drops_italics_but_keeps_code_and_strong_marks() {
        assert_eq!(clean("a *b* and **c** and `d`"), "a b and **c** and `d`");
    }

    #[test]
    fn clean_keeps_plain_prose() {
        let t = "Fixed the race: the test now waits for the health check - 3 runs pass.";
        assert_eq!(clean(t), t);
    }
}
