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

@scene context-full sizes=50 cmd=context args=--full
Shot context-full

# A pane with no work item: the empty state.
@scene context-empty sizes=42,50 cmd=context args=--follow dotfiles
Shot context-empty
