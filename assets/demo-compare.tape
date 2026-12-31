# Records v0.13.0 side-by-side run comparison ([Space] / [X]):
# 1. Two-tap [Space] selection in HISTORY (✓ checkmark + full-row highlight)
# 2. COMPARE #A vs #B modal (notes band, scoreboard, structured 4-column table)
# 3. Interactive ↑/↓ row cursor + auto-scroll into blip Score & CHANGES
# 4. [S] Swap A↔B, [→] step Target B to another run, [Y] Copy Markdown, [Esc] close keeping baseline

Output assets/demo-compare.gif

Set Shell "bash"
Set FontFamily "JetBrainsMono Nerd Font"
Set FontSize 14
Set Framerate 20
Set Width 1320
Set Height 790
Set Padding 14
Set Margin 16
Set MarginFill "#0b0e14"
Set BorderRadius 12
Set WindowBar Colorful
Set WindowBarSize 36
Set Theme { "name": "blip-dark", "background": "#131722", "foreground": "#d0d0d0", "cursor": "#5fafd7", "black": "#1d2230", "red": "#d78787", "green": "#87d787", "yellow": "#d7af5f", "blue": "#5fafd7", "magenta": "#af87d7", "cyan": "#7dcfff", "white": "#d0d0d0", "brightBlack": "#565f89", "brightRed": "#e09a9a", "brightGreen": "#9be09b", "brightYellow": "#e0be78", "brightBlue": "#7dcfff", "brightMagenta": "#c2a1e3", "brightCyan": "#9adfff", "brightWhite": "#e4e4e4" }
Set TypingSpeed 55ms
Set PlaybackSpeed 1.15

Hide
Type 'export PATH="$PWD/target/release:$PATH"'
Enter
Type "blip --privacy --theme default --db assets/demo.db --no-update-check"
Enter
Sleep 2s
Show

Sleep 700ms

# 1. Move to Run #6 ("Upstairs Wi-Fi 5GHz lag test") and press Space to check it
Down
Sleep 220ms
Down
Sleep 220ms
Down
Sleep 450ms
Space
Sleep 1.1s

# 2. Move back up to Run #9 ("Wired Cat6a gigabit check") and press Space -> opens COMPARE #6 vs #9
Up
Sleep 220ms
Up
Sleep 220ms
Up
Sleep 450ms
Space
Sleep 1.9s

# 3. Walk the visual row cursor down through metrics and scroll into blip Score & CHANGES
Down
Sleep 420ms
Down
Sleep 320ms
Down
Sleep 420ms
PageDown
Sleep 600ms
PageDown
Sleep 650ms
PageDown
Sleep 1.8s

# 4. Swap A <-> B (flips scoreboard to A wins), then step Target B with Right
Type "s"
Sleep 1.5s
Right
Sleep 1.5s
PageDown
Sleep 400ms
PageDown
Sleep 400ms
PageDown
Sleep 1.5s

# 5. Copy Markdown comparison to clipboard
Type "y"
Sleep 1.2s

# 6. Close Compare -> keeps baseline #6 checked and parks cursor on second row unselected
Escape
Sleep 1.2s

Hide
Type "q"
Sleep 200ms
