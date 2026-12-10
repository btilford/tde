//! Pushed records, kept per source: what `push` adds and `forget` drops.
//!
//! Each source has its own records. A push replaces the record of the same source
//! with the same key, never another source's: a ticket by its id, a check by its
//! name, branch and change, a link by its target and URL, an agent by its name,
//! session and pane, a note by its target (one note per target per source). A
//! record with a time to live is dropped when it runs out; one without stays until
//! its source forgets it or the daemon stops. Nothing is written to disk.
//!
//! Every change is announced on the [`Hub`]: `work_items` for tickets, links and
//! notes, `checks` for checks, `agents` for agent statuses.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tde_proto::ipc::{ErrorCode, Failure, PushKind, Record, Target, Topic};

use crate::hub::Hub;
use crate::validate::{Checked, check_push, check_source};

/// The most records one source holds; a push of a new record past it is refused.
/// Replacing a record it holds is always taken.
pub const MAX_RECORDS_PER_SOURCE: usize = 1000;

/// The most bytes of records one source holds, as JSON: 4 MiB. With
/// [`MAX_SOURCES`], the most the daemon keeps is 256 MiB at worst, and one producer
/// cannot take it all. A push that would take a source past it is refused.
pub const MAX_BYTES_PER_SOURCE: usize = 4 << 20;

/// The most sources the daemon holds records for. A new source past it takes the place
/// of the source idle longest, the one whose newest record was pushed longest ago, so
/// sources with no ttl cannot lock new ones out.
pub const MAX_SOURCES: usize = 64;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// How often expired records are dropped and announced.
pub const EXPIRE_EVERY: Duration = Duration::from_secs(1);

/// The topic a kind of record is announced on.
pub const fn topic(kind: PushKind) -> Topic {
    match kind {
        PushKind::WorkItem | PushKind::Link | PushKind::Note => Topic::WorkItems,
        PushKind::Check => Topic::Checks,
        PushKind::AgentStatus => Topic::Agents,
    }
}

/// One live pushed record.
#[derive(Debug, Clone, PartialEq)]
pub struct Pushed {
    /// Who pushed it.
    pub source: String,
    /// The record, checked and stripped.
    pub record: Record,
    /// When it was pushed: a newer record wins over an older one for the same thing.
    pub at: Instant,
}

/// What makes two records of one source the same record.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    WorkItem(String),
    Check(String, Option<String>, Option<String>),
    Link(Target, String),
    Agent(String, Option<String>, Option<String>),
    Note(Option<Target>),
}

impl Key {
    fn of(r: &Record) -> Self {
        match r {
            Record::WorkItem(t) => Self::WorkItem(t.id.as_str().to_owned()),
            Record::Check(c) => Self::Check(c.name.clone(), c.branch.clone(), c.change.clone()),
            Record::Link(l) => Self::Link(l.target.clone(), l.url.clone()),
            Record::AgentStatus(a) => {
                Self::Agent(a.agent.clone(), a.session.clone(), a.pane.clone())
            }
            Record::Note(n) => Self::Note(n.target.clone()),
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    record: Record,
    /// Its size as JSON, counted against [`MAX_BYTES_PER_SOURCE`].
    bytes: usize,
    at: Instant,
    expires: Option<Instant>,
}

impl Entry {
    fn live(&self, now: Instant) -> bool {
        self.expires.is_none_or(|e| now < e)
    }
}

/// The daemon's pushed records. Cheap to clone: every clone is the same store.
#[derive(Debug, Clone)]
pub struct Pushes {
    inner: Arc<Mutex<BTreeMap<String, HashMap<Key, Entry>>>>,
    hub: Hub,
}

impl Pushes {
    /// An empty store announcing on `hub`.
    pub fn new(hub: Hub) -> Self {
        Self {
            inner: Arc::default(),
            hub,
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, HashMap<Key, Entry>>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Check and keep a push from `source`; `ttl` in seconds. Returns how many
    /// records were taken (one).
    pub fn push(&self, source: &str, ttl: Option<u64>, record: Record) -> Result<u32, Failure> {
        self.push_aged(source, ttl, record, Duration::ZERO)
    }

    /// [`Self::push`] of a record pushed `age` ago (one queued in the event log while
    /// no daemon ran): its time to live counts from then. One already expired is
    /// dropped and counts as none taken.
    pub fn push_aged(
        &self,
        source: &str,
        ttl: Option<u64>,
        record: Record,
        age: Duration,
    ) -> Result<u32, Failure> {
        let Checked { ttl, mut record } = check_push(source, ttl, record)?;
        // A producer's clock is its own: a time later than now is taken as now, once,
        // here, so what is kept never outranks a later real report of the same agent.
        if let Record::AgentStatus(a) = &mut record {
            a.at = a.at.min(unix_now());
        }
        let now = Instant::now();
        if ttl.is_some_and(|t| t <= age) {
            return Ok(0);
        }
        let at = now.checked_sub(age).unwrap_or(now);
        let bytes = serde_json::to_vec(&record).map_or(usize::MAX, |v| v.len());
        let expires = ttl.map(|t| now + (t - age));
        let kind = record.kind();
        let mut evicted = Vec::new();
        {
            let mut inner = self.lock();
            // At the cap, a new source takes the place of the one idle longest (its
            // newest record is the oldest push of any source). It happens only once the
            // push is known to fit, so a refused push evicts nothing.
            let victim = if !inner.contains_key(source) && inner.len() >= MAX_SOURCES {
                inner
                    .iter()
                    .min_by_key(|(name, records)| {
                        (records.values().map(|e| e.at).max(), (*name).clone())
                    })
                    .map(|(name, _)| name.clone())
            } else {
                None
            };
            // Checked before the source gets an entry: a refused push leaves no empty one.
            let empty = HashMap::new();
            let held_by_source = inner.get(source).unwrap_or(&empty);
            let key = Key::of(&record);
            if !held_by_source.contains_key(&key) && held_by_source.len() >= MAX_RECORDS_PER_SOURCE
            {
                return Err(Failure::new(
                    ErrorCode::Refused,
                    format!(
                        "source {source} holds {MAX_RECORDS_PER_SOURCE} records, the limit: \
                         forget some or give them a ttl"
                    ),
                ));
            }
            let held: usize = held_by_source
                .iter()
                .filter(|(k, _)| **k != key)
                .map(|(_, e)| e.bytes)
                .sum();
            if held.saturating_add(bytes) > MAX_BYTES_PER_SOURCE {
                return Err(Failure::new(
                    ErrorCode::Refused,
                    format!(
                        "source {source} would hold {} bytes of records, the limit is \
                         {MAX_BYTES_PER_SOURCE}: forget some or push smaller records",
                        held.saturating_add(bytes)
                    ),
                ));
            }
            inner.entry(source.to_owned()).or_default().insert(
                key,
                Entry {
                    record,
                    bytes,
                    at,
                    expires,
                },
            );
            if let Some(victim) = victim {
                evicted = inner
                    .remove(&victim)
                    .map(|r| r.values().map(|e| e.record.kind()).collect())
                    .unwrap_or_default();
            }
        }
        self.announce(&evicted);
        self.hub.notify(topic(kind));
        Ok(1)
    }

    /// Drop what `source` pushed: every record, or those of `kind`. Returns how many
    /// were dropped; forgetting a source that pushed nothing drops none.
    pub fn forget(&self, source: &str, kind: Option<PushKind>) -> Result<u32, Failure> {
        check_source(source)?;
        let mut gone = Vec::new();
        {
            let mut inner = self.lock();
            if let Some(records) = inner.get_mut(source) {
                records.retain(|_, e| {
                    let k = e.record.kind();
                    let drop = kind.is_none_or(|want| want == k);
                    if drop {
                        gone.push(k);
                    }
                    !drop
                });
                if records.is_empty() {
                    inner.remove(source);
                }
            }
        }
        self.announce(&gone);
        Ok(u32::try_from(gone.len()).unwrap_or(u32::MAX))
    }

    /// Drop the records whose time ran out, and announce their topics. Returns how
    /// many were dropped.
    pub fn expire(&self) -> usize {
        self.expire_at(Instant::now())
    }

    fn expire_at(&self, now: Instant) -> usize {
        let mut gone = Vec::new();
        {
            let mut inner = self.lock();
            for records in inner.values_mut() {
                records.retain(|_, e| {
                    let live = e.live(now);
                    if !live {
                        gone.push(e.record.kind());
                    }
                    live
                });
            }
            inner.retain(|_, records| !records.is_empty());
        }
        self.announce(&gone);
        gone.len()
    }

    /// Every live record, oldest first.
    pub fn live(&self) -> Vec<Pushed> {
        let now = Instant::now();
        let inner = self.lock();
        let mut all: Vec<Pushed> = inner
            .iter()
            .flat_map(|(source, records)| {
                records.values().filter(|e| e.live(now)).map(|e| Pushed {
                    source: source.clone(),
                    record: e.record.clone(),
                    at: e.at,
                })
            })
            .collect();
        all.sort_by_key(|p| p.at);
        all
    }

    fn announce(&self, kinds: &[PushKind]) {
        let mut topics: Vec<Topic> = kinds.iter().map(|k| topic(*k)).collect();
        topics.sort();
        topics.dedup();
        for t in topics {
            self.hub.notify(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tde_proto::ipc::{AgentPhase, AgentStatusRecord, CheckRecord, CheckStatus, NoteRecord};

    fn check(name: &str, state: CheckStatus) -> Record {
        Record::Check(CheckRecord {
            name: name.into(),
            state,
            branch: Some("main".into()),
            change: None,
            url: None,
            at: 1,
        })
    }

    fn agent_status() -> Record {
        Record::AgentStatus(AgentStatusRecord {
            agent: "bot".into(),
            phase: AgentPhase::Working,
            message: None,
            session: None,
            pane: None,
            cwd: None,
            at: 1,
        })
    }

    fn note(text: &str, pane: &str) -> Record {
        Record::Note(NoteRecord {
            text: text.into(),
            target: Some(Target::Pane { id: pane.into() }),
        })
    }

    fn states(p: &Pushes) -> Vec<(String, Record)> {
        p.live().into_iter().map(|p| (p.source, p.record)).collect()
    }

    #[test]
    fn a_push_replaces_only_its_own_sources_record() {
        let p = Pushes::new(Hub::new());
        p.push("ci", None, check("build", CheckStatus::Running))
            .expect("ok");
        p.push("other", None, check("build", CheckStatus::Failed))
            .expect("ok");
        p.push("ci", None, check("lint", CheckStatus::Passed))
            .expect("ok");
        p.push("ci", None, check("build", CheckStatus::Passed))
            .expect("ok");
        let mut got = states(&p);
        got.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        assert_eq!(
            got,
            [
                ("ci".into(), check("build", CheckStatus::Passed)),
                ("ci".into(), check("lint", CheckStatus::Passed)),
                ("other".into(), check("build", CheckStatus::Failed)),
            ]
        );
    }

    #[test]
    fn forget_drops_a_source_or_one_kind_of_it() {
        let hub = Hub::new();
        let feed = hub.subscribe(vec![Topic::Checks, Topic::WorkItems]);
        let p = Pushes::new(hub);
        p.push("ci", None, check("build", CheckStatus::Running))
            .expect("ok");
        p.push("ci", None, note("deploying", "tmux:%3"))
            .expect("ok");
        p.push("other", None, note("hi", "tmux:%3")).expect("ok");
        assert_eq!(feed.try_iter().count(), 3);

        assert_eq!(p.forget("ci", Some(PushKind::Note)), Ok(1));
        let topics: Vec<Topic> = feed.try_iter().map(|c| c.changed).collect();
        assert_eq!(topics, [Topic::WorkItems]);
        assert_eq!(p.forget("ci", None), Ok(1));
        assert_eq!(p.forget("ci", None), Ok(0), "nothing left to drop");
        assert_eq!(states(&p), [("other".into(), note("hi", "tmux:%3"))]);
        assert!(p.forget("bad name", None).is_err());
    }

    #[test]
    fn records_expire_by_their_ttl_and_are_announced() {
        let hub = Hub::new();
        let feed = hub.subscribe(vec![Topic::Checks]);
        let p = Pushes::new(hub);
        p.push("ci", Some(60), check("build", CheckStatus::Running))
            .expect("ok");
        p.push("ci", None, check("lint", CheckStatus::Passed))
            .expect("ok");
        assert_eq!(feed.try_iter().count(), 2);
        assert_eq!(p.expire_at(Instant::now()), 0);
        assert_eq!(p.live().len(), 2);
        assert_eq!(p.expire_at(Instant::now() + Duration::from_secs(61)), 1);
        assert_eq!(
            states(&p),
            [("ci".into(), check("lint", CheckStatus::Passed))]
        );
        assert_eq!(feed.try_iter().count(), 1, "the expiry is announced");
    }

    #[test]
    fn an_aged_push_keeps_only_what_is_left_of_its_ttl() {
        let p = Pushes::new(Hub::new());
        let old = Duration::from_secs(120);
        assert_eq!(
            p.push_aged("ci", Some(60), check("a", CheckStatus::Passed), old),
            Ok(0)
        );
        assert_eq!(
            p.push_aged("ci", Some(600), check("b", CheckStatus::Passed), old),
            Ok(1)
        );
        assert_eq!(p.live().len(), 1);
        assert_eq!(p.expire_at(Instant::now() + Duration::from_secs(481)), 1);
    }

    #[test]
    fn a_source_holds_at_most_its_limit_but_may_always_replace() {
        let p = Pushes::new(Hub::new());
        for i in 0..MAX_RECORDS_PER_SOURCE {
            p.push("ci", None, check(&format!("c{i}"), CheckStatus::Passed))
                .expect("ok");
        }
        let f = p
            .push("ci", None, check("one-more", CheckStatus::Passed))
            .expect_err("refused");
        assert_eq!(f.code, ErrorCode::Refused);
        assert!(f.message.contains("1000 records"), "{}", f.message);
        p.push("ci", None, check("c0", CheckStatus::Failed))
            .expect("ok");
        p.push("other", None, check("c0", CheckStatus::Failed))
            .expect("ok");
    }

    #[test]
    fn a_source_holds_at_most_its_byte_budget() {
        let small = |n: usize| {
            Record::Note(NoteRecord {
                text: "x".into(),
                target: Some(Target::Ticket {
                    id: format!("BIG-{n}"),
                }),
            })
        };
        // A ticket of about 200 KiB: just under the line limit.
        let ticket = |n: usize| {
            let t: tde_core::ticket::Ticket = serde_json::from_value(serde_json::json!({
                "id": format!("BIG-{n}"),
                "description": "x".repeat(200 << 10),
            }))
            .expect("ticket");
            Record::WorkItem(Box::new(t))
        };
        let p = Pushes::new(Hub::new());
        let fits = MAX_BYTES_PER_SOURCE / (200 << 10);
        for n in 0..fits {
            p.push("sync", None, ticket(n)).expect("under the budget");
        }
        let f = p.push("sync", None, ticket(fits)).expect_err("over");
        assert_eq!(f.code, ErrorCode::Refused);
        assert!(f.message.contains("bytes of records"), "{}", f.message);
        // Replacing a record counts its new size, not both.
        p.push("sync", None, ticket(0)).expect("a replacement fits");
        p.push("sync", None, small(0)).expect("a small record fits");
        p.push("other", None, ticket(0))
            .expect("another source has its own");
    }

    #[test]
    fn the_daemon_holds_at_most_its_limit_of_sources_and_drops_the_one_idle_longest() {
        let hub = Hub::new();
        let p = Pushes::new(hub.clone());
        for i in 0..MAX_SOURCES {
            // s1 holds an agent status, a topic nothing else pushes on.
            let record = if i == 1 {
                agent_status()
            } else {
                check("b", CheckStatus::Passed)
            };
            p.push(&format!("s{i}"), None, record).expect("ok");
        }
        // s0 pushes again: it is no longer the one idle longest, s1 is.
        p.push("s0", None, check("c", CheckStatus::Passed))
            .expect("ok");
        let feed = hub.subscribe(vec![Topic::Agents]);
        p.push("late", None, check("b", CheckStatus::Passed))
            .expect("a full daemon takes a new source");
        let sources: std::collections::BTreeSet<_> =
            p.live().into_iter().map(|r| r.source).collect();
        assert_eq!(sources.len(), MAX_SOURCES);
        assert!(sources.contains("late") && sources.contains("s0"));
        assert!(!sources.contains("s1"), "the source idle longest went");
        assert_eq!(
            feed.try_iter().count(),
            1,
            "its agent status leaving is announced on `agents`, and only that"
        );
        // A source it holds is never evicted by its own pushes.
        p.push("late", None, check("d", CheckStatus::Passed))
            .expect("ok");
        assert_eq!(p.live().len(), MAX_SOURCES + 2);
    }

    #[test]
    fn a_refused_push_to_a_full_daemon_evicts_nothing() {
        let p = Pushes::new(Hub::new());
        for i in 0..MAX_SOURCES {
            p.push(&format!("s{i}"), None, check("b", CheckStatus::Passed))
                .expect("ok");
        }
        let big = Record::Note(tde_proto::ipc::NoteRecord {
            target: None,
            text: "x".repeat(MAX_BYTES_PER_SOURCE + 1),
        });
        assert!(p.push("late", None, big).is_err());
        assert_eq!(p.live().len(), MAX_SOURCES);
    }

    #[test]
    fn a_refused_push_keeps_nothing_and_announces_nothing() {
        let hub = Hub::new();
        let feed = hub.subscribe(vec![Topic::WorkItems]);
        let p = Pushes::new(hub);
        assert!(p.push("ci", None, note("x", "not-a-pane")).is_err());
        assert!(p.live().is_empty());
        assert_eq!(feed.try_iter().count(), 0);
    }
}
