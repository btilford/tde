# The dashboard (story tde-dashboard-overview): `tde dash --fake`, a card per work
# item of the sample, sorted by attention. 3 across at 180 columns and 2 at 120,
# beside the "needs a decision" column; the list below 120.

@scene dash sizes=180,120,80,50 cmd=dash
Shot dash

# l moves the focus (▌ and the border.focus frame) one card on, j a row down.
@scene dash-focus sizes=180 cmd=dash
Type "lj"
Shot dash-focus

# ]t opens the next tab: Review is another story's, and says which.
@scene dash-tab sizes=120 cmd=dash
Type "]t"
Shot dash-review-tab

# No work items: the empty state (board SurfEmpty).
@scene dash-empty sizes=120,50 cmd=dash args=--empty
Shot dash-empty

# The decision column focused (Tab): the approver's ask with its choices as
# digits, then 2 (Always) armed, waiting for its second press.
@scene dash-answer sizes=180,120 cmd=dash
Tab
Sleep 800ms
Shot dash-answer
Type "2"
Sleep 300ms
Shot dash-answer-armed

# v cycles the views: cards, then the list, then the grid of one-line cards.
@scene dash-grid sizes=180 cmd=dash
Type "vv"
Sleep 300ms
Shot dash-grid

# The list at 120 columns: what needs a decision first, then a line per card.
@scene dash-list sizes=120 cmd=dash
Type "v"
Sleep 300ms
Shot dash-list

# Below 120 the entries and the cards share one frame: the focused section's heading
# has `▌` and border.focus. Tab takes the focus to the entries.
@scene dash-narrow-focus sizes=80,50 cmd=dash
Tab
Sleep 300ms
Shot dash-narrow-decisions

# --full, the phone (boards SurfPhone, SurfPhoneMore): what needs you first, its
# choices as buttons to tap, then the cards as two-line rows.
@scene dash-phone sizes=50 cmd=dash args=--full
Sleep 800ms
Shot dash-phone

# Loading (`--fake-delay`): the frame, the column and a spinner where the cards go,
# in the summary and for the quota; the snapshot lands at 3s, the quota at 4.5s.
@scene dash-loading sizes=120 cmd=dash args=--fake-delay 3000
Shot dash-loading
Sleep 1s
Shot dash-loading-quota

# Loading below 120 columns, in the list `v` picks and on the phone: the same
# spinners, in one frame, never a blank body.
@scene dash-loading-narrow sizes=80,50 cmd=dash args=--fake-delay 3000
Shot dash-loading-narrow

@scene dash-loading-list sizes=120 cmd=dash args=--fake-delay 3000
Type "v"
Sleep 200ms
Shot dash-loading-list

@scene dash-loading-phone sizes=50 cmd=dash args=--full --fake-delay 3000
Shot dash-loading-phone
