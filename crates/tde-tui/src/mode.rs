//! The portal's modes, shown as tabs with counts (decision 20).

use tde_core::EntityKind;

/// A portal mode. `gt` and `gT` cycle through them in normal mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Sessions, saved conversations, projects and bookmarks: everything but the
    /// per-agent rows, which sessions already carry (decision 38).
    All,
    /// One row per session, carrying its agent.
    Sessions,
    /// One row per agent, plus the saved conversations an agent can resume.
    Agents,
    /// Projects.
    Projects,
    /// Bookmarked items.
    Bookmarks,
    /// Every saved conversation: the week strip, groups and filters (decision 58).
    History,
}

impl Mode {
    /// Every mode, in tab order. All comes last: it is where the portal opens, and
    /// the tabs to its left read as the parts it is made of.
    pub const ALL: [Self; 6] = [
        Self::Sessions,
        Self::Agents,
        Self::Projects,
        Self::Bookmarks,
        Self::History,
        Self::All,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Sessions => 0,
            Self::Agents => 1,
            Self::Projects => 2,
            Self::Bookmarks => 3,
            Self::History => 4,
            Self::All => 5,
        }
    }

    /// The next mode, wrapping (`gt`).
    pub const fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    /// The previous mode, wrapping (`gT`).
    pub const fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    /// The tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Sessions => "Sessions",
            Self::Agents => "Agents",
            Self::Projects => "Projects",
            Self::Bookmarks => "Bookmarks",
            Self::History => "History",
        }
    }

    /// What the mode lists, said for `:mode` completion.
    pub const fn about(self) -> &'static str {
        match self {
            Self::All => "everything but the agent rows",
            Self::Sessions => "one row per session",
            Self::Agents => "one row per agent, and saved conversations",
            Self::Projects => "your projects",
            Self::Bookmarks => "your bookmarked items",
            Self::History => "every saved conversation",
        }
    }

    /// The entity kind whose glyph labels the tab when full words do not fit (review
    /// finding 10: icons plus counts, not abbreviations). `None` for All, which keeps
    /// its word.
    pub const fn icon_kind(self) -> Option<EntityKind> {
        match self {
            Self::All => None,
            Self::Sessions => Some(EntityKind::Session),
            Self::Agents => Some(EntityKind::Agent),
            Self::Projects => Some(EntityKind::Project),
            Self::Bookmarks => Some(EntityKind::Bookmark),
            Self::History => Some(EntityKind::Conversation),
        }
    }

    /// What one result of this mode is called, for "No session matches ...".
    pub const fn noun(self) -> &'static str {
        match self {
            Self::All => "item",
            Self::Sessions => "session",
            Self::Agents => "agent",
            Self::Projects => "project",
            Self::Bookmarks => "bookmark",
            Self::History => "conversation",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_and_prev_cycle_every_mode_and_wrap() {
        let mut m = Mode::Sessions;
        let mut seen = Vec::new();
        for _ in 0..Mode::ALL.len() {
            seen.push(m);
            m = m.next();
        }
        assert_eq!(seen, Mode::ALL);
        assert_eq!(m, Mode::Sessions);
        // All is the last tab: past it wraps to Sessions, before it is History.
        assert_eq!(Mode::ALL.last(), Some(&Mode::All));
        assert_eq!(Mode::All.next(), Mode::Sessions);
        assert_eq!(Mode::All.prev(), Mode::History);
        assert_eq!(Mode::Bookmarks.next(), Mode::History);
        for m in Mode::ALL {
            assert_eq!(m.next().prev(), m);
        }
    }
}
