# Your actions (docs/actions.md) in the portal: the actions menu offers the ones that
# apply to the row (api, on this machine), after its own items, and `:run` completes their names.

@scene actions-menu sizes=120,80 args=--config docs/tapes/actions.yaml
Escape
Down
Type "a"
Sleep 1s
Shot portal-actions-menu

@scene actions-run sizes=120 args=--config docs/tapes/actions.yaml
Escape
Type ":run "
Tab
Shot portal-actions-run-complete
