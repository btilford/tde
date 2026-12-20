//! A source's list of open work items (story tde-dash-live-work-items).
//!
//! A source with a `list` command prints every open work item it knows as a JSON
//! array. Each entry is a ticket in the format of [`Ticket`], with three keys only a
//! list has: `size`, `plans` and `anchors` ([`ListedTicket`]). The source's `map`,
//! `hide` and `layout` apply to each entry as they do to one ticket. The output is
//! untrusted: [`read_list`] skips an entry that is not valid, and says why, and
//! loads the rest.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Criterion, SourceConfig, Ticket, TicketError};
use crate::work::{Check, CheckSource, CheckState, Plan, WorkItem};

/// The most entries a list may have. The rest are skipped, with a warning.
pub const MAX_LISTED: usize = 1000;

/// The keys an entry may have beyond the ticket format.
const LIST_KEYS: [&str; 3] = ["size", "plans", "anchors"];

/// Where a work item is worked on, named outright: branches and worktree
/// directories. Matched exactly, besides what tde infers from the branch and the
/// path (`tickets.id_patterns`, `worktree.branch`, `worktree.path`).
///
/// It travels in a daemon's `work_items` reply, so it ignores unknown keys; a
/// source's own output is read strictly ([`read_list`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Anchors {
    /// Branch names, for example `feat/DEMO-7`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    /// Worktree directories: absolute, or under the home directory (`~/...`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<String>,
}

impl Anchors {
    /// Whether it names nothing.
    pub fn is_empty(&self) -> bool {
        self.branches.is_empty() && self.worktrees.is_empty()
    }

    /// Whether it names `branch` or the worktree at `worktree`. `~` is `home`.
    pub fn names(&self, worktree: Option<&Path>, branch: Option<&str>, home: &Path) -> bool {
        if branch.is_some_and(|b| self.branches.iter().any(|x| x == b)) {
            return true;
        }
        let Some(w) = worktree else { return false };
        self.worktrees.iter().any(|x| {
            let path = match x.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => PathBuf::from(x),
            };
            path.is_absolute() && path.components().eq(w.components())
        })
    }
}

/// A plan or handoff of a listed work item, and its tasks. Ignores unknown keys,
/// like [`Anchors`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ListedPlan {
    /// Its name, for example `Plans/api-v2.md`.
    pub name: String,
    /// What it is: free text, `plan` when unset (for example `handoff`).
    #[serde(default = "plan_kind")]
    pub kind: String,
    /// Its tasks, in order: a string, or `{text, done}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Criterion>,
}

fn plan_kind() -> String {
    "plan".to_owned()
}

/// [`ListedPlan`] as a source prints it: unknown keys are errors.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcePlan {
    name: String,
    #[serde(default = "plan_kind")]
    kind: String,
    #[serde(default)]
    tasks: Vec<Criterion>,
}

impl From<SourcePlan> for ListedPlan {
    fn from(p: SourcePlan) -> Self {
        Self {
            name: p.name,
            kind: p.kind,
            tasks: p.tasks,
        }
    }
}

/// [`Anchors`] as a source prints them: unknown keys are errors.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SourceAnchors {
    branches: Vec<String>,
    worktrees: Vec<String>,
}

impl From<SourceAnchors> for Anchors {
    fn from(a: SourceAnchors) -> Self {
        Self {
            branches: a.branches,
            worktrees: a.worktrees,
        }
    }
}

/// One entry of a list: a ticket, and what only a list says of it. Ignores
/// unknown keys, like [`Anchors`]; the ticket itself stays strict (its own format).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ListedTicket {
    /// The ticket.
    pub ticket: Ticket,
    /// Its size, for example `M` or `5`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// Its plans and handoffs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<ListedPlan>,
    /// Where it is worked on, named outright.
    #[serde(default, skip_serializing_if = "Anchors::is_empty")]
    pub anchors: Anchors,
}

impl ListedTicket {
    /// The work item as the dashboard and the sidebar show it: the ticket's, with
    /// `size X` after its kind and status, and the plans' tasks as checks.
    pub fn to_work_item(&self) -> WorkItem {
        let mut w = self.ticket.to_work_item();
        if let Some(size) = self
            .size
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let at =
                usize::from(self.ticket.kind.is_some()) + usize::from(self.ticket.status.is_some());
            w.meta.insert(at, format!("size {size}"));
        }
        w.plans = self
            .plans
            .iter()
            .map(|p| Plan {
                name: p.name.clone(),
                kind: p.kind.clone(),
                tasks: p
                    .tasks
                    .iter()
                    .map(|t| {
                        let check = Check::new(t.text(), CheckSource::Plan);
                        if t.done() {
                            check.with_state(CheckState::Done)
                        } else {
                            check
                        }
                    })
                    .collect(),
            })
            .collect();
        w
    }
}

/// Read the output of `source`'s list command: a JSON array of tickets with the
/// list's own keys. An entry that is not valid, or repeats an id, is skipped and
/// the reason added to the warnings; output that is not an array is an error.
pub fn read_list(
    stdout: &str,
    source: &SourceConfig,
) -> Result<(Vec<ListedTicket>, Vec<String>), TicketError> {
    let v: Value = serde_json::from_str(stdout).map_err(|e| TicketError::Invalid(e.to_string()))?;
    let Value::Array(entries) = v else {
        return Err(TicketError::Invalid(
            "expected a JSON array of tickets".to_owned(),
        ));
    };
    let mut warnings = Vec::new();
    if entries.len() > MAX_LISTED {
        warnings.push(format!(
            "{} entries; only the first {MAX_LISTED} are read",
            entries.len()
        ));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (n, entry) in entries.into_iter().take(MAX_LISTED).enumerate() {
        match read_entry(entry, source) {
            Ok(t) if !seen.insert(t.ticket.id.clone()) => warnings.push(format!(
                "entry {n} is skipped: `{}` is listed twice; the first is kept",
                t.ticket.id.as_str()
            )),
            Ok(t) => out.push(t),
            Err(why) => warnings.push(format!("entry {n} is skipped: {why}")),
        }
    }
    Ok((out, warnings))
}

/// One entry: the list's keys taken out (unless hidden) before the source's `map`
/// runs, so `map` cannot rename a key onto them; the rest read as a ticket.
fn read_entry(mut entry: Value, source: &SourceConfig) -> Result<ListedTicket, String> {
    let Value::Object(obj) = &mut entry else {
        return Err("expected a JSON object".to_owned());
    };
    let mut take = |key: &str| {
        let v = obj.remove(key);
        v.filter(|_| !source.hide.iter().any(|h| h == key))
    };
    let [size, plans, anchors] = LIST_KEYS.map(&mut take);
    let size = match size {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => return Err("`size` must be a string or a number".to_owned()),
    };
    let plans: Vec<ListedPlan> = plans
        .map(serde_json::from_value::<Vec<SourcePlan>>)
        .transpose()
        .map_err(|e| format!("`plans`: {e}"))?
        .unwrap_or_default()
        .into_iter()
        .map(ListedPlan::from)
        .collect();
    let anchors: Anchors = anchors
        .map(serde_json::from_value::<SourceAnchors>)
        .transpose()
        .map_err(|e| format!("`anchors`: {e}"))?
        .map(Anchors::from)
        .unwrap_or_default();
    let ticket = Ticket::from_value(entry, None, source).map_err(|e| e.to_string())?;
    Ok(ListedTicket {
        ticket,
        size,
        plans,
        anchors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> SourceConfig {
        SourceConfig {
            list: vec!["list-tickets".to_owned()],
            ..SourceConfig::new("notes", "show-ticket")
        }
    }

    const LIST: &str = r#"[
      {"id": "DEMO-7", "title": "Paint the bikeshed", "type": "story",
       "status": "in-progress", "priority": "high", "size": "M",
       "plans": [{"name": "Plans/paint.md",
                  "tasks": [{"text": "primer", "done": true}, "two coats"]}],
       "anchors": {"branches": ["feat/paint"], "worktrees": ["~/wt/paint"]}},
      {"id": "DEMO-8", "title": "Fix the gate", "size": 3},
      {"id": "DEMO-7", "title": "again"},
      {"title": "no id"},
      {"id": "DEMO-9", "colour": "red"},
      {"id": "DEMO-10", "plans": "nope"},
      "a string",
      {"id": "DEMO-11", "size": ["L"]}
    ]"#;

    #[test]
    fn a_list_loads_its_good_entries_and_says_why_the_rest_are_skipped() {
        let (items, warnings) = read_list(LIST, &source()).expect("list");
        let ids: Vec<_> = items.iter().map(|t| t.ticket.id.as_str()).collect();
        assert_eq!(ids, ["DEMO-7", "DEMO-8"]);
        assert_eq!(items[1].size.as_deref(), Some("3"));
        assert_eq!(warnings.len(), 6, "{warnings:?}");
        assert!(warnings[0].contains("entry 2") && warnings[0].contains("twice"));
        assert!(warnings[1].contains("entry 3") && warnings[1].contains("id"));
        assert!(warnings[2].contains("colour"), "{warnings:?}");
        assert!(warnings[3].contains("`plans`"), "{warnings:?}");
        assert!(warnings[4].contains("JSON object"), "{warnings:?}");
        assert!(warnings[5].contains("`size`"), "{warnings:?}");
    }

    #[test]
    fn output_that_is_not_an_array_is_an_error() {
        let e = read_list(r#"{"id": "DEMO-7"}"#, &source()).expect_err("object");
        assert!(e.to_string().contains("array"), "{e}");
        assert!(read_list("not json", &source()).is_err());
    }

    #[test]
    fn a_listed_ticket_shows_kind_status_size_and_its_plan_tasks() {
        let (items, _) = read_list(LIST, &source()).expect("list");
        let w = items[0].to_work_item();
        assert_eq!(w.meta, ["story", "in-progress", "size M", "high"]);
        assert_eq!(w.plans.len(), 1);
        assert_eq!(w.plans[0].kind, "plan");
        let states: Vec<_> = w.plans[0].tasks.iter().map(|t| t.state).collect();
        assert_eq!(states, [CheckState::Done, CheckState::Open]);
        assert!(
            w.plans[0]
                .tasks
                .iter()
                .all(|t| t.source == CheckSource::Plan)
        );
        // No kind or status: the size leads.
        assert_eq!(items[1].to_work_item().meta, ["size 3"]);
    }

    #[test]
    fn map_hide_and_layout_apply_to_each_entry() {
        let mut s = source();
        s.map.insert("summary".into(), "title".into());
        s.hide = vec!["size".into(), "assignee".into()];
        let (items, warnings) = read_list(
            r#"[{"id": "DEMO-7", "summary": "mapped", "size": "M", "assignee": "sam"}]"#,
            &s,
        )
        .expect("list");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(items[0].ticket.title.as_deref(), Some("mapped"));
        assert_eq!(items[0].size, None);
        assert_eq!(items[0].ticket.assignee, None);
    }

    #[test]
    fn anchors_name_a_branch_or_a_worktree_exactly() {
        let (items, _) = read_list(LIST, &source()).expect("list");
        let a = &items[0].anchors;
        let home = Path::new("/home/user");
        assert!(a.names(None, Some("feat/paint"), home));
        assert!(!a.names(None, Some("feat/paint-2"), home));
        assert!(a.names(Some(Path::new("/home/user/wt/paint")), None, home));
        assert!(a.names(Some(Path::new("/home/user/wt/paint/")), None, home));
        assert!(!a.names(Some(Path::new("/home/user/wt/paint/sub")), None, home));
        let relative = Anchors {
            worktrees: vec!["wt/paint".into()],
            ..Anchors::default()
        };
        assert!(!relative.names(Some(Path::new("wt/paint")), None, home));
    }

    #[test]
    fn a_source_s_plans_and_anchors_are_strict() {
        let (items, warnings) = read_list(
            r#"[{"id": "DEMO-1", "plans": [{"name": "p", "colour": "red"}]},
                {"id": "DEMO-2", "anchors": {"branches": [], "tags": ["x"]}},
                {"id": "DEMO-3"}]"#,
            &source(),
        )
        .expect("list");
        let ids: Vec<_> = items.iter().map(|t| t.ticket.id.as_str()).collect();
        assert_eq!(ids, ["DEMO-3"]);
        assert!(warnings[0].contains("`plans`") && warnings[0].contains("colour"));
        assert!(warnings[1].contains("`anchors`") && warnings[1].contains("tags"));
    }

    #[test]
    fn a_listed_ticket_on_the_wire_ignores_unknown_keys() {
        let t: ListedTicket = serde_json::from_str(
            r#"{"ticket": {"id": "DEMO-7"}, "size": "M", "later": 1,
                "plans": [{"name": "p", "later": true}],
                "anchors": {"branches": ["b"], "later": []}}"#,
        )
        .expect("a newer daemon's record");
        assert_eq!(t.size.as_deref(), Some("M"));
        assert_eq!(t.plans[0].kind, "plan");
        assert_eq!(t.anchors.branches, ["b"]);
    }

    #[test]
    fn too_many_entries_are_cut_with_a_warning() {
        let many: Vec<String> = (0..=MAX_LISTED)
            .map(|n| format!(r#"{{"id": "T-{n}"}}"#))
            .collect();
        let (items, warnings) =
            read_list(&format!("[{}]", many.join(",")), &source()).expect("list");
        assert_eq!(items.len(), MAX_LISTED);
        assert!(warnings[0].contains("only the first"), "{warnings:?}");
    }
}
