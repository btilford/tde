//! Listed work items in the entity graph, and the dashboard's [`WorkItemSource`]
//! over them (story tde-dash-live-work-items).
//!
//! [`add_work_items`] adds one `work_item` entity per item of a [`Listing`], with a
//! `tracks` link to every worktree it is on. A worktree is on a work item when the
//! id tde infers for it is the item's id (the sidebar's rules: the stored link, the
//! branch, then the path; [`TicketSetup::infer`]), or when the item's `anchors`
//! name its branch or its directory. [`ListedWork`] answers for those entities by
//! their id, so a work item with no session yet still has its kind, status, size
//! and plan.

use std::collections::HashMap;
use std::path::Path;

use tde_core::ticket::Clues;
use tde_core::{
    Anchor, Detail, EntityKind, HostId, Item, ItemId, Link, LinkKind, Profile, TicketId, WorkItem,
    WorkItemSource,
};

use super::{Listing, TicketSetup};

/// The entity id of the work item `id` of source `source` on `host`.
pub fn work_item_id(host: &HostId, source: &str, id: &TicketId) -> ItemId {
    ItemId::on_host(
        EntityKind::WorkItem,
        host,
        &format!("{source}/{}", id.as_str()),
    )
}

/// A worktree of the snapshot, as a work item is matched against it.
struct Place<'a> {
    item: &'a Item,
    /// The ticket id inferred for it.
    inferred: Option<TicketId>,
    path: &'a str,
    branch: Option<&'a str>,
}

/// Add the work items of `listing` to `items`, on `host`, each tracking the
/// worktrees of `host` it is on, under the project of the first of them. A work item
/// takes the profile of the first worktree it tracks (personal when it tracks
/// none) and tracks no worktree of another profile.
pub fn add_work_items(
    listing: &Listing,
    setup: &TicketSetup,
    host: &HostId,
    items: &mut Vec<Item>,
) {
    let places: Vec<Place<'_>> = items
        .iter()
        .filter(|i| &i.host == host)
        .filter_map(|i| match &i.detail {
            Detail::Worktree { path, branch, .. } => Some(Place {
                item: i,
                inferred: setup
                    .infer(&Clues {
                        branch: branch.as_deref(),
                        worktree: Some(Path::new(path)),
                        ..Clues::default()
                    })
                    .map(|(id, _)| id),
                path,
                branch: branch.as_deref(),
            }),
            _ => None,
        })
        .collect();
    let projects: std::collections::HashSet<&ItemId> = items
        .iter()
        .filter(|i| i.kind() == EntityKind::Project)
        .map(|i| &i.id)
        .collect();
    let mut added = Vec::new();
    for (source, listed) in &listing.items {
        let id = &listed.ticket.id;
        let on: Vec<&Item> = places
            .iter()
            .filter(|p| {
                p.inferred.as_ref() == Some(id)
                    || listed
                        .anchors
                        .names(Some(Path::new(p.path)), p.branch, &setup.home)
            })
            .map(|p| p.item)
            .collect();
        let profile = on.first().map_or(Profile::Personal, |w| w.profile);
        let project = on
            .first()
            .and_then(|w| w.parents.iter().find(|p| projects.contains(p)).cloned());
        let mut item = Item::new(
            work_item_id(host, source, id),
            listed
                .ticket
                .title
                .clone()
                .unwrap_or_else(|| id.as_str().to_owned()),
            host.clone(),
            profile,
            Detail::WorkItem {
                source: source.clone(),
                reference: id.as_str().to_owned(),
            },
        );
        if let Some(p) = &project {
            item = item.child_of(p);
        }
        item.links = on
            .iter()
            .filter(|w| w.profile == profile)
            .map(|w| Link {
                kind: LinkKind::Tracks,
                to: w.id.clone(),
            })
            .collect();
        added.push(item);
    }
    items.extend(added);
}

/// The dashboard's work items: a [`Listing`]'s, by the entity id
/// [`add_work_items`] gave each.
#[derive(Debug, Clone, Default)]
pub struct ListedWork {
    by_item: HashMap<ItemId, WorkItem>,
}

impl ListedWork {
    /// The work items of `listing` on `host`, each marked stale when the last run
    /// of its own source failed.
    pub fn new(listing: &Listing, host: &HostId) -> Self {
        let by_item = listing
            .items
            .iter()
            .map(|(source, listed)| {
                let id = work_item_id(host, source, &listed.ticket.id);
                let mut w = listed.to_work_item();
                w.item = Some(id.clone());
                w.origin = Some(format!("listed by {source}"));
                w.stale = listing.failed.get(source).cloned();
                (id, w)
            })
            .collect();
        Self { by_item }
    }
}

impl WorkItemSource for ListedWork {
    fn lookup(&self, _: &Anchor) -> Option<WorkItem> {
        None
    }

    fn by_item(&self, item: &ItemId) -> Option<WorkItem> {
        self.by_item.get(item).cloned()
    }
}

#[cfg(test)]
mod tests;
