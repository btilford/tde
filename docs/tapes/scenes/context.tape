# The context sidebar (story tde-context-sidebar): `tde context --fake`, on the
# mockup's api-refactor pane. 42 columns is the sidebar, 50 the phone (`--full`).
# gt and gT cycle the tabs; a tab shows only when it has data.

@scene context-tabs sizes=42 cmd=context
Shot context-ticket
Type "gt"
Shot context-checks
Type "A"
Shot context-checks-all
Type "Agt"
Shot context-plan
Type "gt"
Shot context-links
Type "gt"
Shot context-agents
# The ticket's own tab, from its layout groups: after Agents.
Type "gt"
Shot context-review

@scene context-full sizes=50 cmd=context args=--full
Shot context-full
# gT from the first tab wraps round to the last: the ticket's own tab.
Type "gT"
Shot context-full-review

# A pane with no work item: the empty state.
@scene context-empty sizes=42,50 cmd=context args=--follow infra
Shot context-empty

# A pane in a removed worktree: no work item, and the empty state says to close it.
@scene context-gone sizes=42 cmd=context args=--follow old-flags
Shot context-gone

# A held key shows in the mode line with what can follow it, as vim's which-key.
@scene context-held sizes=42 cmd=context
Type "g"
Shot context-held

# `:` opens the shared command line: completion offers the sidebar's verbs, and
# `:link` ties the pane's checkout to a ticket (sample data stores nothing).
@scene context-cmd sizes=42 cmd=context
Type ":"
Shot context-cmd
Type "link API-150"
Enter
Shot context-cmd-link

# Loading (the sample held back with the hidden `--fake-delay`): the frame draws at
# once and each part fills in as it arrives, a spinner in its place until then.
# Parts land at 4s (the panes), 6s (the ticket) and 8s (the todo lists).
@scene context-loading sizes=42 cmd=context args=--fake-delay 4000
Shot context-loading
Sleep 2.5s
Shot context-loading-panes
Sleep 500ms
Shot context-loading-todos
