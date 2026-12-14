# Portal screenshots. One scene per block; scripts/media.sh runs each block in a
# fresh `tde portal --fake` at every size it lists.
#
#   @scene <name> [sizes=180,120,80,50] [args=<extra tde portal args>]
#   Shot <name>     -> docs/screenshots/<name>-<cols>.png
#
# Everything else is plain VHS. The portal opens in insert mode on the All tab.

@scene all
Shot portal-all

@scene search
Type "bil"
Shot portal-search

@scene no-results
Type "zzqx"
Shot portal-no-results

@scene normal sizes=120
Escape
Shot portal-normal

@scene modes sizes=120
Escape
Type "gt"
Shot portal-sessions
Type "gt"
Shot portal-agents
Type "gt"
Shot portal-projects
Type "gt"
Shot portal-bookmarks
Type "gt"
Shot portal-history

# A lone `]` only starts a key: one that starts nothing says what it could have.
@scene bracket-hint sizes=120,50
Escape
Type "]z"
Shot portal-bracket-hint

@scene profile-work sizes=120 args=--profile work
Shot portal-profile-work

@scene view-search sizes=120 args=--view search
Shot portal-view-search

@scene view-bookmarks sizes=120 args=--view bookmarks
Shot portal-view-bookmarks

@scene no-bookmarks sizes=120 args=--no-bookmarks
Shot portal-no-bookmarks

@scene project-preview sizes=180,120
Escape
Type "gtgtgt"
Type "j"
Shot portal-project-preview

@scene agents-live sizes=120 args=--mode agents
Shot portal-agents-live

@scene agents-search sizes=120 args=--mode agents
Type "rate"
Shot portal-agents-search

# Loading (`--fake-delay`): drawn at once with the search line usable, a chip per
# source in the header. The sources land at 4s (sessions), 6s (their agents), 8s
# (History) and 10s (projects, then the bookmarks); what was typed stays, and the
# last shot has every source in.
@scene loading sizes=120,80,50 args=--fake-delay 4000
Type "api"
Shot portal-loading
Sleep 3s
Shot portal-loading-sessions
Sleep 5s
Shot portal-loading-done

# History while it loads: its tab spins in place of its count, and the list says
# what is being read rather than that there is nothing.
@scene loading-history sizes=120,50 args=--fake-delay 4000 --mode history
Shot portal-loading-history-mode
