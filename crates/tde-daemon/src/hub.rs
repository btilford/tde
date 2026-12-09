//! The change feed: per-topic sequence numbers and the connections that follow them.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tde_proto::ipc::{Changed, MAX_SAFE_INTEGER, Topic};

/// The most changes queued for one subscriber that has not read them.
const SUBSCRIBER_QUEUE: usize = 64;

/// Where changes are announced. Cheap to clone: every clone is the same hub.
#[derive(Debug, Clone, Default)]
pub struct Hub {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Debug, Default)]
struct Inner {
    seq: BTreeMap<Topic, u64>,
    subscribers: Vec<(Vec<Topic>, SyncSender<Changed>)>,
}

impl Hub {
    /// A hub with no subscribers.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Announce that `topic` changed: its seq rises by one and every connection that
    /// follows it gets a [`Changed`]. Connections that went away are dropped here.
    pub fn notify(&self, topic: Topic) {
        let mut inner = self.lock();
        let seq = inner.seq.entry(topic).or_insert(0);
        *seq = (*seq + 1).min(MAX_SAFE_INTEGER - 1);
        let changed = Changed {
            changed: topic,
            seq: *seq,
        };
        inner.subscribers.retain(|(topics, tx)| {
            !topics.contains(&topic)
                || match tx.try_send(changed) {
                    // A subscriber this far behind sees a gap in `seq` and re-reads.
                    Ok(()) | Err(TrySendError::Full(_)) => true,
                    Err(TrySendError::Disconnected(_)) => false,
                }
        });
    }

    /// Follow `topics`: the receiver gets a [`Changed`] for each later change, up to
    /// [`SUBSCRIBER_QUEUE`] unread; past that changes are dropped, which the `seq` gap shows.
    pub(crate) fn subscribe(&self, topics: Vec<Topic>) -> Receiver<Changed> {
        let (tx, rx) = sync_channel(SUBSCRIBER_QUEUE);
        self.lock().subscribers.push((topics, tx));
        rx
    }

    /// How many connections follow anything, for tests.
    #[cfg(test)]
    fn subscribers(&self) -> usize {
        self.lock().subscribers.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_rises_per_topic_and_only_followers_hear() {
        let hub = Hub::new();
        let agents = hub.subscribe(vec![Topic::Agents]);
        let both = hub.subscribe(vec![Topic::Agents, Topic::Panes]);
        hub.notify(Topic::Agents);
        hub.notify(Topic::Panes);
        hub.notify(Topic::Agents);

        let got: Vec<_> = agents.try_iter().collect();
        assert_eq!(
            got,
            [
                Changed {
                    changed: Topic::Agents,
                    seq: 1
                },
                Changed {
                    changed: Topic::Agents,
                    seq: 2
                },
            ]
        );
        let got: Vec<_> = both.try_iter().collect();
        assert_eq!(got.len(), 3);
        assert_eq!(
            got[1],
            Changed {
                changed: Topic::Panes,
                seq: 1
            }
        );
    }

    #[test]
    fn a_dropped_subscriber_is_forgotten_on_the_next_change() {
        let hub = Hub::new();
        drop(hub.subscribe(vec![Topic::Checks]));
        let kept = hub.subscribe(vec![Topic::Agents]);
        hub.notify(Topic::Agents);
        assert_eq!(hub.subscribers(), 2, "not a topic it follows: kept");
        hub.notify(Topic::Checks);
        assert_eq!(hub.subscribers(), 1);
        assert_eq!(kept.try_iter().count(), 1);
    }
}
