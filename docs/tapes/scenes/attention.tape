# The attention cycle and the stalled signal (story tde-attention-cycle). `]a` and
# `[a` step through what needs you (blocked first, then error), then what wants a
# look (stalled, done-unseen), across every host. The `--fake` sample has three agents asking a
# question or a permission on two hosts, one stalled agent
# (`pi`, working but silent for 25 minutes) and one finished agent not looked at.
# Every Escape is followed by a Sleep, so it never reads as Alt with the next key.

# `tde portal --attention` (what `prefix a a` runs) opens on the first item, in
# normal mode: the most urgent, with its inline answer. The header counts what
# needs you, `3 need you`, the same count the nav and the status bar show for the
# sample; the walk goes on to the two that want a look.
@scene attention-start sizes=180,120,80,50 args=--attention
Sleep 600ms
Shot portal-attention-start

# `]a` goes on to the next, across hosts, and the card shows its answer.
@scene attention-cycle sizes=120,50
Escape
Sleep 300ms
Type "]a"
Sleep 600ms
Shot portal-cycle-1
Type "]a"
Sleep 600ms
Shot portal-cycle-2
Type "]a"
Sleep 600ms
Shot portal-cycle-3

# After the blocked ones comes the stalled agent, in orange: `◑ stalled` says it in
# a glyph and a word as well as the color. It needs a look, not an answer.
@scene attention-stalled sizes=180,120,80,50
Escape
Sleep 300ms
Type "]a]a]a]a"
Sleep 600ms
Shot portal-cycle-stalled

# Then done and not seen, and `[a` goes back the other way.
@scene attention-done sizes=120
Escape
Sleep 300ms
Type "]a]a]a]a]a"
Sleep 600ms
Shot portal-cycle-done
Type "[a"
Sleep 600ms
Shot portal-cycle-back

# Past the last item the walk comes round, and says so: `wrapped to 1 of 3 need you`.
@scene attention-wrap sizes=120
Escape
Sleep 300ms
Type "]a]a]a]a]a]a"
Sleep 600ms
Shot portal-cycle-wrapped

# An answer moves the cycle on: the first stop is a permission, a plain yes is checked
# against a fresh read (the host answers slowly), sent, and the next item shows, with the
# send and the place in the walk in the mode line.
@scene attention-answer sizes=120
Escape
Sleep 300ms
Type "]a"
Sleep 800ms
Type "1"
Shot portal-cycle-checking
Sleep 2500ms
Shot portal-cycle-answered

# A 16-color terminal has no orange: the stalled color falls back to yellow, and the
# glyph and the word still tell it from working (also yellow).
@scene attention-16-colors sizes=120 args=--colors 16
Escape
Sleep 300ms
Type "]a]a]a]a"
Sleep 600ms
Shot portal-stalled-16-colors
