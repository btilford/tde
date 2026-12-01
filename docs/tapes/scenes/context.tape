# The context sidebar (story tde-context-sidebar): `tde context --fake`, on the
# mockup's api-refactor pane. 42 columns is the sidebar, 50 the phone (`--full`).
# ] and [ cycle the tabs; a tab shows only when it has data.

@scene context-tabs sizes=42 cmd=context
Shot context-ticket
Type "]"
Shot context-checks
Type "A"
Shot context-checks-all
Type "A]"
Shot context-plan
Type "]"
Shot context-links
Type "]"
Shot context-agents
# The ticket's own tab, from its layout groups: after Agents.
Type "]"
Shot context-review

@scene context-full sizes=50 cmd=context args=--full
Shot context-full
# [ from the first tab wraps round to the last: the ticket's own tab.
Type "["
Shot context-full-review

# A pane with no work item: the empty state.
@scene context-empty sizes=42,50 cmd=context args=--follow infra
Shot context-empty

# A pane in a removed worktree: no work item, and the empty state says to close it.
@scene context-gone sizes=42 cmd=context args=--follow old-flags
Shot context-gone
