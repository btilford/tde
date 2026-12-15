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

# `menus:` (docs/actions.md#menus): the portal's menu in two sections, the second
# under its heading, with a built-in moved after your actions and the others hidden.
@scene actions-menu-sections sizes=120 args=--config docs/tapes/actions-menus.yaml
Escape
Down
Type "a"
Sleep 1s
Shot portal-actions-menu-sections

# `prefix a x` in tmux opens the which-key again over your actions' keys
# (`tde keys --which-key --actions`).
@scene actions-which-key sizes=120,50 cmd=keys args=--which-key --actions --config docs/tapes/actions.yaml
Shot keys-which-key-actions
