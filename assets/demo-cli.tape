# Records v0.13.0 headless CLI, live shell auto-completion, and scriptable output formats:
# Zsh Tab completion (--compare, saved runs, verified --server nodes), --compare --md,
# pretty --cli (with --note, Speed Range, Streams, BLIP SUMMARY), --history --md, --simple, and --json.
# Run via ./assets/record.sh demo-cli (always uses --privacy and seeded demo DB; zero real IP/ISP leaks).

Output assets/demo-cli.gif

Set Shell "zsh"
Set FontFamily "JetBrainsMono Nerd Font"
Set FontSize 13
Set Framerate 20
Set Width 1460
Set Height 820
Set Padding 14
Set Margin 14
Set MarginFill "#0b0e14"
Set BorderRadius 12
Set WindowBar Colorful
Set WindowBarSize 36
Set Theme { "name": "blip-dark", "background": "#131722", "foreground": "#d0d0d0", "cursor": "#5fafd7", "black": "#1d2230", "red": "#d78787", "green": "#87d787", "yellow": "#d7af5f", "blue": "#5fafd7", "magenta": "#af87d7", "cyan": "#7dcfff", "white": "#d0d0d0", "brightBlack": "#565f89", "brightRed": "#e09a9a", "brightGreen": "#9be09b", "brightYellow": "#e0be78", "brightBlue": "#7dcfff", "brightMagenta": "#c2a1e3", "brightCyan": "#9adfff", "brightWhite": "#e4e4e4" }
Set TypingSpeed 32ms
Set PlaybackSpeed 1.75

Hide
Type '_d="$(mktemp -d)" && cp assets/demo.db "$_d/history.db" && cp docs/registry/servers.json "$_d/verified_servers.json" && cp docs/registry/servers.json.sig "$_d/verified_servers.json.sig"'
Enter
Sleep 400ms
Type 'export PATH="$PWD/target/release:$PATH" BLIP_HOME="$_d" PROMPT="❯ " RPROMPT=""'
Enter
Sleep 300ms
Type 'autoload -Uz compinit && compinit -u -d "$_d/zcompdump" && eval "$(blip --completions zsh)"'
Enter
Sleep 800ms
Type "setopt AUTO_LIST LIST_AMBIGUOUS NO_BEEP; zstyle ':completion:*' group-name ''; zstyle ':completion:*:descriptions' format '%F{cyan}-- %d --%f'; clear"
Enter
Sleep 500ms
Show

# 1. Live Zsh auto-completion: flags -> saved run IDs -> Markdown compare
Type "blip --com"
Sleep 400ms
Tab
Sleep 2.2s
Type "pare "
Sleep 300ms
Tab
Sleep 2.5s
Type "prev latest --md --privacy"
Enter
Sleep 3.5s

# 2. Live offline dynamic server completion from signed registry
Type "blip --server het"
Sleep 350ms
Tab
Sleep 350ms
Tab
Sleep 2.5s
Ctrl+C
Sleep 400ms

# 3. Pretty --cli with run note, Speed Range, Streams, and BLIP SUMMARY
Type "clear"
Enter
Sleep 300ms
Type 'blip --cli --duration 4 --privacy --note "CI sanity check" --no-save --no-update-check'
Enter
Sleep 21s
Sleep 3s

# 4. Markdown history export + scriptable --simple and --json outputs
Type "clear"
Enter
Sleep 300ms
Type "blip --history 5 --md --privacy"
Enter
Sleep 3s

Type "blip --cli --simple --duration 3 --privacy --no-save --no-update-check"
Enter
Sleep 17s
Sleep 2s

Type "blip --cli --json --duration 3 --privacy --no-save --no-update-check | head -n 18"
Enter
Sleep 17s
Sleep 3.5s
