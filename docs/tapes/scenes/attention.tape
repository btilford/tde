# The attention cycle and the silent signal (story tde-attention-cycle). `]a` and
# `[a` step through what needs you (blocked first, then error), then what wants a
# look (done-unseen), across every host. The `--fake` sample has three agents asking a
# question or a permission on two hosts, one silent agent (`pi`, working but silent
# for 25 minutes, which no walk stops on) and one finished agent not looked at.
# Every Escape is followed by a Sleep, so it never reads as Alt with the next key.

# `tde portal --attention` (what `prefix a a` runs) opens on the first item, in
# normal mode: the most urgent, with its inline answer. The header counts what
# needs you, `3 need you`, the same count the nav and the status bar show for the
# sample; the walk goes on to the one that wants a look.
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

# The silent agent is on no walk: `]a` never stops on it. A search takes the cursor
# there, and `◌ silent` says it in a glyph and a word as well as a dim yellow. It has
# nothing to answer, so its card is one line of what to act on.
@scene attention-silent sizes=180,120,80,50
Escape
Sleep 300ms
Type "/cli"
Sleep 300ms
Escape
Sleep 300ms
Type "j"
Sleep 600ms
Shot portal-silent-card

# Then done and not seen, and `[a` goes back the other way.
@scene attention-done sizes=120
Escape
Sleep 300ms
Type "]a]a]a]a"
Sleep 600ms
Shot portal-cycle-done
Type "[a"
Sleep 600ms
Shot portal-cycle-back

# Past the last item the walk comes round, and says so: `wrapped to 1 of 3 need you`.
@scene attention-wrap sizes=120
Escape
Sleep 300ms
Type "]a]a]a]a]a"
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

# A 16-color terminal has no dim yellow: the silent color falls back to yellow, and the
# glyph and the word still tell it from working (also yellow).
@scene attention-16-colors sizes=120 args=--colors 16
Escape
Sleep 300ms
Type "/cli"
Sleep 300ms
Escape
Sleep 300ms
Type "j"
Sleep 600ms
Shot portal-silent-16-colors
