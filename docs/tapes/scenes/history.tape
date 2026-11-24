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
