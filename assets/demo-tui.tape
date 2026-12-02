# Records the interactive TUI for the README. Run via assets/record.sh
# so that assets/demo.db is seeded first.
#
#   vhs assets/demo-tui.tape

Output assets/demo-tui.gif

Set FontSize 15
Set Width 1240
Set Height 720
Set Padding 12
Set TypingSpeed 30ms
Set PlaybackSpeed 2

Sleep 400ms
Type "python3 blip.py --privacy --db assets/demo.db"
Enter

# Let the async network metadata fetch populate the header/profile boxes.
Sleep 3s

# Kick off a live speed test and let the ping/download/upload phases animate.
Type "r"
Sleep 22s

# Inspect a run in the detail modal, step through rows, then close and quit.
Enter
Sleep 4s
Right
Sleep 2s
Enter
Sleep 700ms
Type "q"
Sleep 500ms
