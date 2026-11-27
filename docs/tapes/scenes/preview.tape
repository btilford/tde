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

# Two sesh sessions on one directory (story tde-sesh-shared-path): notes and reviews
# are two projects, and the preview of reviews shows the directory it shares with
# notes. reviews is the last project, after notes.
@scene preview-shared-path sizes=120,80 args=--mode projects
Escape
Type "G"
Shot portal-preview-shared-path
