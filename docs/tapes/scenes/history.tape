# History screenshots (tde-history-view): the week strip, groups, filters, the
# preview and the date picker, over the invented `--fake` history. Each block runs
# in a fresh `tde portal --fake --view history`, which opens in normal mode.

@scene history args=--view history
Shot history

@scene history-day sizes=120,50 args=--view history
Type "hh"
Shot history-day

@scene history-by-project sizes=120 args=--view history
Type "g"
Shot history-by-project

@scene history-filtered sizes=180,120,50 args=--view history
Type ":filter agent=cl,op messages=20+"
Enter
Type "j"
Shot history-filtered

@scene history-filter-bar sizes=120 args=--view history
Type "F"
Type "channel=telegram"
Shot history-filter-bar
Enter
Shot history-telegram

@scene history-date sizes=120,80 args=--view history
Type "d"
Type "jjj"
Shot history-date-picker
Enter
Shot history-date-range

# Row actions (tde-history-actions): the `a` menu on a History row, a pinned and
# tagged row, the hidden filter and the export prompt and overwrite card. The
# export goes to the throwaway home's temp dir.

@scene history-actions sizes=120,80,50 args=--view history
Type "a"
Shot history-actions

@scene history-pinned sizes=120,50 args=--view history
Type "jp"
Type "t"
Type "review later"
Shot history-tag-prompt
Enter
Shot history-pinned
Type "jj"
Shot history-pinned-idle

@scene history-tag-complete sizes=120,50 args=--view history
Type "t"
Type "review"
Enter
Type "jt"
Type "re"
Shot history-tag-complete

@scene history-actions-pinned sizes=120 args=--view history
Type "jp"
Type "a"
Shot history-actions-pinned

@scene history-actions-hidden sizes=120 args=--view history
Type "jD"
Type ":filter hidden=yes"
Enter
Type "a"
Shot history-actions-hidden

@scene history-after-hide sizes=120,50 args=--view history
Type "jD"
Shot history-after-hide

@scene history-keys sizes=120 args=--view history
Type "?"
Type "conversation"
Shot history-keys

@scene history-key-menu sizes=120,50 args=--view history
Type "?"
Shot history-key-menu

@scene history-hidden sizes=120,50 args=--view history
Type "jD"
Type ":filter hidden=yes"
Enter
Shot history-hidden

@scene history-export sizes=120,80,50 args=--view history
Type "E"
Shot history-export-prompt
Enter
Type "E"
Enter
Shot history-export-confirm
