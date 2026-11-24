# The date picker (story tde-date-picker): `tde date --fake`. A component for other
# surfaces; nothing opens it yet, so this command is how to see it. The fake clock is
# Friday 15 January 2027. 80 columns is the main board, 50 the phone; the popup is
# 47 wide in both.

# Presets on the left, the month grid on the right: the grid follows the preset.
@scene date-presets sizes=80,50 cmd=date
Shot date-presets
Type "jj"
Shot date-this-week

# The input line takes relative text and says what it resolved to.
@scene date-input sizes=80,50 cmd=date args=--input 'since mon'
Shot date-input

# Text that does not parse says why, in place.
@scene date-error sizes=80,50 cmd=date args=--input 'nov 31'
Shot date-error

# v starts a range on the grid, hjkl grows it, Enter would apply it.
@scene date-range sizes=80,50 cmd=date args=--cursor 2027-01-12
Type "vlll"
Shot date-range
Type "t"
Type "KKKKKKKKK"
Shot date-times

# A range that spans two months shows the month it begins in.
@scene date-text-range sizes=80 cmd=date args=--input 'dec 20..jan 4'
Shot date-text-range
