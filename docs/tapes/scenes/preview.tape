# Preview layouts and kinds (decisions 18, 34, story tde-portal-layout-preview).
# `Type` with a raw 0x1f character sends C-/: VHS has no Ctrl+/.

@scene preview-columns sizes=180
Escape
Shot portal-preview-columns

@scene preview-top sizes=120,80
Escape
Shot portal-preview-top

# A phone: no preview at all, rich rows (decision 34).
@scene preview-phone sizes=50
Escape
Shot portal-preview-phone-none

@scene preview-bottom sizes=120 args=--config docs/tapes/preview-bottom.yaml
Escape
Shot portal-preview-bottom

@scene preview-session sizes=180,120
Type "gateway"
Shot portal-preview-session

@scene preview-agent sizes=180,120 args=--mode agents
Escape
Shot portal-preview-agent

@scene preview-pane sizes=120 args=--mode bookmarks
Type "pane"
Shot portal-preview-pane

@scene preview-hidden sizes=120,80
Type ""
Shot portal-preview-hidden

# Two sesh sessions on one directory (stories tde-sesh-shared-path and
# tde-project-preview-shared-dir): notes and reviews are two projects. The preview of
# reviews shows the directory it shares (in its header at 80 columns), the command it
# starts with (`runs gh dash`) and the other name there (`also: notes`). reviews is
# selected by searching for it, not by its place in the list.
@scene preview-shared-path sizes=120,80 args=--mode projects
Type "reviews"
Sleep 300ms
Shot portal-preview-shared-path

# An agent left in a removed worktree (story tde-preview-sidebar-gone-titles): its
# header and its session's pane say `worktree gone`, with no state glyph.
@scene preview-gone sizes=120 args=--mode agents
Type "old"
Sleep 300ms
Shot portal-preview-gone

# The same session's preview: its panes, each `worktree gone` with no glyph.
@scene preview-gone-session sizes=120
Type "old-flags"
Sleep 300ms
Shot portal-preview-gone-session
