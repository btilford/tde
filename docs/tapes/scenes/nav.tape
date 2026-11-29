# The nav sidebar (story tde-nav-sidebar): `tde nav --fake`, the nav boards' hosts,
# sessions and agents. 42 columns is the sidebar width the captures support (the
# nav's own target is 34; its layout is unit-tested at 28, 34, 50 and 80), 50 the
# phone (`--full`). Every Escape is followed by a Sleep, so it never reads as Alt
# with the next key.

# Full (decision 42): session blocks, inline cards, last lines, host states.
@scene nav-full sizes=42 cmd=nav
Shot nav-full
# A blocked agent's inline card, then the card folded once its pane has focus
# (the sample's jump moves its made-up focus).
Type "/"
Type "refactor"
Enter
Sleep 300ms
Shot nav-blocked-card
Type "j"
Enter
Sleep 300ms
Shot nav-card-answering
Escape
Sleep 300ms
# Last lines show under the cursor's row only. A done agent the user has not seen:
# off the cursor, its one row; on it, its last answer, read from its conversation
# (the pane shows another text, so the shot proves the source).
Type "/"
Type "docs"
Enter
Sleep 600ms
Shot nav-done-off-cursor
Type "j"
Sleep 600ms
Shot nav-done-unseen
Escape
Sleep 300ms
# A stalled agent: off the cursor, its one row; on it, what to act on.
Type "/"
Type "cli"
Enter
Sleep 300ms
Shot nav-stalled-off-cursor
Type "j"
Sleep 600ms
Shot nav-stalled-on-cursor
Escape
Sleep 300ms
# Cached rows, a host still loading and one that is down.
Type "G"
Shot nav-hosts

# A root group folds like a block (story tde-nav-last-from-conversation): `k` onto
# its header selects it like any row, space folds it to one row that says what it
# hides; a click on the glyph does the same.
@scene nav-group-fold sizes=42 cmd=nav
Type "k"
Sleep 300ms
Shot nav-group-selected
Type " "
Sleep 300ms
Shot nav-group-folded

# Condensed (`--dense`, or z): one row per session, grouped by host.
@scene nav-condensed sizes=42 cmd=nav args=--dense
Shot nav-condensed

# L or :lens opens the picker, with the config's lenses too; 2 picks status. The
# cursor moves off the lens shown (●), so the two marks show apart.
@scene nav-lenses sizes=42 cmd=nav
Type "L"
Type "j"
Shot nav-lens-picker
Type "2"
Shot nav-lens-status

# / filters as it is typed.
@scene nav-filter sizes=42 cmd=nav
Type "/"
Type "api"
Shot nav-filter

# r on an agent row: one line, typed into its pane only on Enter.
@scene nav-reply sizes=42 cmd=nav
Type "r"
Type "ADR 12, the routing one"
Shot nav-reply

# The phone (`--full`, decision 37): two-line tap targets, buttons for choices.
@scene nav-phone sizes=50 cmd=nav args=--full
Shot nav-phone
# The permission card as padded buttons, a blank row above and below.
Type "/"
Type "refactor"
Enter
Sleep 600ms
Shot nav-phone-card

# The attention cycle in the nav (story tde-attention-cycle): `]a` steps to the next
# agent that needs you, its block unfolded so the card shows, and the mode line says
# the place in the walk. Blocked first, then the stalled agent in orange, then done.
@scene nav-cycle sizes=42 cmd=nav
Type "]a"
Sleep 300ms
Shot nav-cycle-1
Type "]a"
Sleep 300ms
Shot nav-cycle-2
Type "]a"
Sleep 300ms
Shot nav-cycle-stalled
Type "]a"
Sleep 300ms
Shot nav-cycle-done

# Condensed, the stalled agent's row says it in a word as well as the orange.
@scene nav-cycle-condensed sizes=42 cmd=nav args=--dense
Type "]a]a]a"
Sleep 300ms
Shot nav-stalled-condensed

# A 16-color terminal: stalled falls back to yellow, the word and glyph stay.
@scene nav-stalled-16-colors sizes=42 cmd=nav args=--colors 16
Type "]a]a]a"
Sleep 300ms
Shot nav-stalled-16-colors
