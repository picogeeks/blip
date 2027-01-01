#!/usr/bin/env bash
# blip (Rust) installer for macOS and Linux.
#
#   curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
#
# Environment:
#   BLIP_VERSION         latest (default) or a release tag such as v0.10.0
#   BLIP_INSTALL_DIR     installation directory (default: ~/.local/bin)
#   BLIP_REPO            GitHub repository (default: picogeeks/blip)
#   BLIP_NO_DESKTOP      set to 1/true/yes/on to skip Linux .desktop entry install
#   BLIP_NO_MODIFY_PATH  set to 1/true/yes/on to skip shell PATH profile setup
#   BLIP_NO_UNICODE      set to 1/true/yes/on to force the ASCII fallback
#   NO_COLOR             disable ANSI colours when set
#
# This script is intentionally bash 3.2 compatible because macOS ships bash 3.2.

set -euo pipefail

REPO="${BLIP_REPO:-picogeeks/blip}"
VERSION="${BLIP_VERSION:-latest}"
INSTALL_DIR="${BLIP_INSTALL_DIR:-${XDG_BIN_HOME:-${HOME:-}/.local/bin}}"
PROG="blip"
DRY_RUN=0
UNINSTALL=0
NO_DESKTOP=0
NO_MODIFY_PATH=0
UNICODE_MODE="auto"

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
}

die() {
    err "$*"
    exit 1
}

# ---------------------------------------------------------------------------
# Presentation helpers
# ---------------------------------------------------------------------------

C_RESET=''
C_BOLD=''
C_ACCENT=''
C_MUTED=''
C_WARN=''
C_DOWN=''
C_UP=''
C_WHITE=''

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-}" != "dumb" ]; then
    C_RESET="$(printf '\033[0m')"
    C_BOLD="$(printf '\033[1m')"
    C_ACCENT="$(printf '\033[38;5;39m')"
    C_MUTED="$(printf '\033[38;5;244m')"
    C_WARN="$(printf '\033[38;5;214m')"
    C_DOWN="$(printf '\033[38;5;42m')"
    C_UP="$(printf '\033[38;5;141m')"
    C_WHITE="$(printf '\033[38;5;255m')"
fi

BLIP_LOGO_UNICODE_HEAD='██╗     ██╗ '
BLIP_LOGO_UNICODE_REST='██║     ██║██╗██████╗
██████╗ ██║██║██╔══██╗
██████╔╝██║██║██████╔╝
╚═════╝ ╚═╝╚═╝██╔═══╝'
BLIP_LOGO_ASCII_HEAD=' _     _ _      '
BLIP_LOGO_ASCII_REST='| |__ | (_)_ __
| '\''_ \| | | '\''_ \
| |_) | | | |_) |
|_.__/|_|_| .__/'

paint() {
    code="$1"
    shift
    if [ -n "$code" ]; then
        printf '%s%s%s' "$code" "$*" "$C_RESET"
    else
        printf '%s' "$*"
    fi
}

accent() { paint "$C_ACCENT" "$@"; }
dim() { paint "$C_MUTED" "$@"; }
warn() { paint "$C_WARN" "$@"; }
down() { paint "$C_DOWN" "$@"; }
up() { paint "$C_UP" "$@"; }
white() { paint "$C_WHITE" "$@"; }
strong() { paint "$C_BOLD$C_WHITE" "$@"; }
heading() { paint "$C_BOLD$C_ACCENT" "$@"; }

print_logo() {
    if [ "$UNICODE" -eq 1 ]; then
        logo_head="$BLIP_LOGO_UNICODE_HEAD"
        logo_rest="$BLIP_LOGO_UNICODE_REST"
    else
        logo_head="$BLIP_LOGO_ASCII_HEAD"
        logo_rest="$BLIP_LOGO_ASCII_REST"
    fi
    printf '%s%s\n' "$(white "$logo_head")" "$(accent "$SYM_DOT")"
    printf '%s\n' "$(white "$logo_rest")"
    printf '%s%s%s %s %s\n' \
        "$C_MUTED" 'made with' "$C_RESET" \
        "$(dim "$SYM_HEART")" \
        "$(dim 'by picogeeks')"
}

print_header() {
    printf '\n'
    print_logo
    printf '\n'
    printf '  %s %s\n' "$(strong 'blip installer')" "$(dim "$SYM_DOT terminal bandwidth & latency monitor")"
    printf '\n'
}

row() {
    printf '  %s  %s  %s\n' \
        "$(accent "$SYM_ARROW")" \
        "$(dim "$(printf '%-12s' "$1")")" \
        "$2"
}

ok_row() {
    printf '  %s  %s  %s\n' \
        "$(down "$SYM_OK")" \
        "$(dim "$(printf '%-12s' "$1")")" \
        "$2"
}

note_row() {
    printf '  %s  %s  %s\n' \
        "$(warn "$SYM_WARN")" \
        "$(dim "$(printf '%-12s' "$1")")" \
        "$2"
}

print_quick_start() {
    printf '  %s\n\n' "$(heading 'Quick start')"
    printf '    %s  %s\n' "$(white 'blip')"                "$(dim 'launch the interactive TUI')"
    printf '    %s  %s\n' "$(white 'blip --cli')"          "$(dim 'run a speed test in the terminal')"
    printf '    %s  %s\n' "$(white 'blip --simple')"       "$(dim 'print Ping / Download / Upload only')"
    printf '    %s  %s\n' "$(white 'blip --json')"         "$(dim 'print the result as JSON')"
    printf '    %s  %s\n' "$(white 'blip --history')"      "$(dim 'show saved test runs')"
    printf '    %s  %s\n' "$(white 'blip --doctor')"       "$(dim 'diagnose runtime and connectivity')"
    printf '    %s  %s\n' "$(white 'blip --version')"      "$(dim 'print the installed version')"
    printf '    %s  %s\n' "$(white 'blip --help')"         "$(dim 'list every option')"
    printf '    %s  %s\n' "$(white 'man blip')"            "$(dim 'open the manual page')"
    printf '\n'
    printf '    %s\n' "$(dim 'Add --privacy to redact ISP, location, IPs, interface, and VPN.')"
}

print_footer() {
    printf '  %s  %s\n' "$(dim 'Docs')" "$(accent "https://github.com/${REPO}")"
    printf '  %s  %s\n' "$(dim 'Issues')" "$(accent "https://github.com/${REPO}/issues")"
}

# Escape a string as a safe POSIX single-quoted literal: 'foo'\''bar'
posix_single_quote() {
    _psq_s="$1"
    _psq_out=""
    while :; do
        case "$_psq_s" in
            *"'"*)
                _psq_pre="${_psq_s%%\'*}"
                _psq_s="${_psq_s#*\'}"
                _psq_out="${_psq_out}${_psq_pre}'\\''"
                ;;
            *)
                _psq_out="${_psq_out}${_psq_s}"
                break
                ;;
        esac
    done
    printf "'%s'" "$_psq_out"
}

# Escape a string as a safe Fish single-quoted literal: 'foo\'bar\\baz'
fish_single_quote() {
    _fsq_s="$1"
    _fsq_out=""
    while :; do
        case "$_fsq_s" in
            *\\*)
                _fsq_pre="${_fsq_s%%\\*}"
                _fsq_s="${_fsq_s#*\\}"
                _fsq_out="${_fsq_out}${_fsq_pre}\\\\"
                ;;
            *)
                _fsq_out="${_fsq_out}${_fsq_s}"
                break
                ;;
        esac
    done
    _fsq_s="$_fsq_out"
    _fsq_out=""
    while :; do
        case "$_fsq_s" in
            *"'"*)
                _fsq_pre="${_fsq_s%%\'*}"
                _fsq_s="${_fsq_s#*\'}"
                _fsq_out="${_fsq_out}${_fsq_pre}\\'"
                ;;
            *)
                _fsq_out="${_fsq_out}${_fsq_s}"
                break
                ;;
        esac
    done
    printf "'%s'" "$_fsq_out"
}

pretty_path() {
    case "$1" in
        "$HOME")
            printf '~'
            ;;
        "$HOME/"*)
            # shellcheck disable=SC2088
            printf '~/%s' "${1#"$HOME/"}"
            ;;
        *)
            printf '%s' "$1"
            ;;
    esac
}

path_has_dir() {
    _phd_target="$1"
    _phd_rest="${PATH:-}:"
    while [ -n "$_phd_rest" ]; do
        _phd_entry="${_phd_rest%%:*}"
        _phd_rest="${_phd_rest#*:}"
        while [ "$_phd_entry" != "/" ] && [ "${_phd_entry%/}" != "$_phd_entry" ]; do
            _phd_entry="${_phd_entry%/}"
        done
        if [ "$_phd_entry" = "$_phd_target" ]; then
            return 0
        fi
    done
    return 1
}

print_uninstall_hint() {
    hint_base="https://github.com/${REPO}/releases/latest/download/install.sh"
    default_dir="${HOME:-}/.local/bin"
    while [ "$default_dir" != "/" ] && [ "${default_dir%/}" != "$default_dir" ]; do
        default_dir="${default_dir%/}"
    done
    if [ "$INSTALL_DIR" = "$default_dir" ]; then
        printf '  curl -fsSL %s | bash -s -- --uninstall\n' "$hint_base"
    else
        printf '  curl -fsSL %s | BLIP_INSTALL_DIR=%s bash -s -- --uninstall\n' \
            "$hint_base" "$(posix_single_quote "$INSTALL_DIR")"
    fi
}

usage() {
    cat <<'USAGE'
Usage: install.sh [options]

Options:
  -h, --help         Show this help and exit
  --dry-run          Print the detected platform, URLs, and PATH targets
  --uninstall        Remove the installed blip binary and installer PATH block
  --no-desktop       Skip installing the Linux .desktop application menu entry
  --no-modify-path   Skip adding the install directory to shell PATH profiles
  --unicode          Force the Unicode block logo and glyphs
  --no-unicode       Use the ASCII fallback logo and glyphs

Environment:
  BLIP_VERSION         latest (default) or a release tag such as v0.10.0
  BLIP_INSTALL_DIR     installation directory (default: ~/.local/bin)
  BLIP_REPO            GitHub repository (default: picogeeks/blip)
  BLIP_NO_DESKTOP      set to 1/true/yes/on to skip Linux .desktop entry install
  BLIP_NO_MODIFY_PATH  set to 1/true/yes/on to skip shell PATH profile setup
  BLIP_NO_UNICODE      set to 1/true/yes/on to force the ASCII fallback
  NO_COLOR             disable ANSI colours when set
USAGE
}

for arg in "$@"; do
    case "$arg" in
        -h|--help)
            usage
            exit 0
            ;;
        --dry-run)
            DRY_RUN=1
            ;;
        --uninstall)
            UNINSTALL=1
            ;;
        --no-desktop)
            NO_DESKTOP=1
            ;;
        --no-modify-path)
            NO_MODIFY_PATH=1
            ;;
        --unicode)
            UNICODE_MODE="unicode"
            ;;
        --no-unicode)
            UNICODE_MODE="ascii"
            ;;
        *)
            die "unknown argument: $arg (try --help)"
            ;;
    esac
done

if [ "$NO_DESKTOP" -eq 0 ]; then
    case "${BLIP_NO_DESKTOP:-}" in
        1|[Tt][Rr][Uu][Ee]|[Yy][Ee][Ss]|[Oo][Nn])
            NO_DESKTOP=1
            ;;
    esac
fi

if [ "$NO_MODIFY_PATH" -eq 0 ]; then
    case "${BLIP_NO_MODIFY_PATH:-}" in
        1|[Tt][Rr][Uu][Ee]|[Yy][Ee][Ss]|[Oo][Nn])
            NO_MODIFY_PATH=1
            ;;
    esac
fi

UNICODE=1
case "$UNICODE_MODE" in
    ascii)
        UNICODE=0
        ;;
    unicode)
        UNICODE=1
        ;;
    *)
        case "${BLIP_NO_UNICODE:-}" in
            1|[Tt][Rr][Uu][Ee]|[Yy][Ee][Ss]|[Oo][Nn])
                UNICODE=0
                ;;
        esac
        if [ "$UNICODE" -eq 1 ] && [ "${TERM:-}" = "dumb" ]; then
            UNICODE=0
        fi
        ;;
esac

if [ "$UNICODE" -eq 1 ]; then
    SYM_ARROW='→'
    SYM_OK='✓'
    SYM_DOT='●'
    SYM_HEART='♥'
    SYM_WARN='!'
else
    SYM_ARROW='->'
    SYM_OK='ok'
    SYM_DOT='*'
    SYM_HEART='<3'
    SYM_WARN='!'
fi

if [ -z "${HOME:-}" ]; then
    die "HOME is not set"
fi

case "$HOME" in
    *[[:cntrl:]]*)
        die "HOME contains unsupported control characters"
        ;;
esac

# Normalize INSTALL_DIR: expand leading ~, resolve relative paths, strip trailing slashes.
# shellcheck disable=SC2088
case "$INSTALL_DIR" in
    "~")
        INSTALL_DIR="$HOME"
        ;;
    "~/"*)
        INSTALL_DIR="$HOME/${INSTALL_DIR#\~/}"
        ;;
esac
case "$INSTALL_DIR" in
    /*)
        ;;
    "")
        die "BLIP_INSTALL_DIR cannot be empty"
        ;;
    *)
        INSTALL_DIR="$(pwd)/$INSTALL_DIR"
        ;;
esac
while [ "$INSTALL_DIR" != "/" ] && [ "${INSTALL_DIR%/}" != "$INSTALL_DIR" ]; do
    INSTALL_DIR="${INSTALL_DIR%/}"
done
case "$INSTALL_DIR" in
    *[[:cntrl:]]*)
        die "BLIP_INSTALL_DIR contains unsupported control characters"
        ;;
    "/")
        die "BLIP_INSTALL_DIR cannot be /"
        ;;
esac

case "$REPO" in
    *[!A-Za-z0-9._/-]*|/*|*/|*//*|"")
        die "BLIP_REPO contains invalid characters: $REPO"
        ;;
    */*)
        ;;
    *)
        die "BLIP_REPO must be in owner/repo form"
        ;;
esac

case "$VERSION" in
    latest)
        ;;
    v[0-9]*)
        case "$VERSION" in
            *[!A-Za-z0-9._+-]*)
                die "BLIP_VERSION contains invalid characters: $VERSION"
                ;;
        esac
        ;;
    *)
        die "BLIP_VERSION must be 'latest' or a release tag such as v0.10.0"
        ;;
esac

case "$INSTALL_DIR" in
    */bin)
        MAN_DIR="${INSTALL_DIR%/bin}/share/man"
        ;;
    *)
        MAN_DIR="${XDG_DATA_HOME:-${HOME:-}/.local/share}/man"
        ;;
esac
MAN_PATH="$MAN_DIR/man1/${PROG}.1"
XDG_DATA_ROOT="${XDG_DATA_HOME:-${HOME:-}/.local/share}"
BASH_COMP_PATH="$XDG_DATA_ROOT/bash-completion/completions/${PROG}"
ZSH_COMP_PATH="$XDG_DATA_ROOT/zsh/site-functions/_${PROG}"
FISH_COMP_PATH="${XDG_CONFIG_HOME:-${HOME:-}/.config}/fish/completions/${PROG}.fish"
DESKTOP_PATH="$XDG_DATA_ROOT/applications/${PROG}.desktop"
DESKTOP_ICON_PATH="$XDG_DATA_ROOT/icons/hicolor/scalable/apps/${PROG}.svg"

# ---------------------------------------------------------------------------
# Shell PATH profile helpers (Bash, Zsh, Fish, POSIX sh)
# ---------------------------------------------------------------------------

MARKER_START='# >>> blip initialize >>>'
MARKER_END='# <<< blip initialize <<<'

_raw_login_shell="${SHELL:-}"
LOGIN_SHELL="${_raw_login_shell##*/}"
LOGIN_SHELL="${LOGIN_SHELL#-}"

detect_parent_shell() {
    _dps_comm=""
    if [ -n "${PPID:-}" ] && [ -r "/proc/${PPID}/comm" ]; then
        IFS= read -r _dps_comm < "/proc/${PPID}/comm" || _dps_comm=""
    fi
    if [ -z "$_dps_comm" ] && [ -n "${PPID:-}" ] && command -v ps >/dev/null 2>&1; then
        _dps_comm="$(ps -p "$PPID" -o comm= 2>/dev/null || true)"
    fi
    # Strip any leading path, leading '-', and trailing whitespace/arguments.
    _dps_comm="${_dps_comm#"${_dps_comm%%[![:space:]]*}"}"
    _dps_comm="${_dps_comm%%[[:space:]]*}"
    _dps_comm="${_dps_comm##*/}"
    _dps_comm="${_dps_comm#-}"
    case "$_dps_comm" in
        fish|zsh|bash|sh|dash|ash|ksh)
            printf '%s' "$_dps_comm"
            ;;
    esac
}

PARENT_SHELL="$(detect_parent_shell)"
ACTIVE_SHELL="${PARENT_SHELL:-$LOGIN_SHELL}"
USER_SHELL="$ACTIVE_SHELL"

ZSH_DIR="${ZDOTDIR:-$HOME}"
ZSHRC_PATH="$ZSH_DIR/.zshrc"
FISH_CONFIG_ROOT="${XDG_CONFIG_HOME:-$HOME/.config}/fish"
FISH_CONF_PATH="$FISH_CONFIG_ROOT/conf.d/${PROG}.fish"

strip_blip_block_to_file() {
    _sbb_src="$1"
    _sbb_dst="$2"
    awk -v start="$MARKER_START" -v end="$MARKER_END" '
        BEGIN { skip = 0; blank_buf = 0 }
        $0 == start { skip = 1; blank_buf = 0; next }
        $0 == end   { if (skip) { skip = 0; next } }
        skip { next }
        $0 == "" { blank_buf++; next }
        {
            while (blank_buf > 0) { print ""; blank_buf-- }
            print $0
        }
        END {
            while (blank_buf > 0) { print ""; blank_buf-- }
        }
    ' "$_sbb_src" > "$_sbb_dst"
}

remove_posix_profile_block() {
    _rpp_file="$1"
    _rpp_tmp="$2"
    if [ ! -f "$_rpp_file" ]; then
        return 1
    fi
    if ! grep -Fq "$MARKER_START" "$_rpp_file" 2>/dev/null \
        || ! grep -Fq "$MARKER_END" "$_rpp_file" 2>/dev/null; then
        return 1
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
        row 'Would clean' "$(pretty_path "$_rpp_file") (PATH entry)"
        return 0
    fi
    if strip_blip_block_to_file "$_rpp_file" "$_rpp_tmp" 2>/dev/null \
        && ( cat "$_rpp_tmp" > "$_rpp_file" ) 2>/dev/null; then
        ok_row 'Cleaned' "$(pretty_path "$_rpp_file") (PATH entry)"
        return 0
    else
        note_row 'PATH' "could not clean $(pretty_path "$_rpp_file")"
        return 1
    fi
}

# Collect deduplicated POSIX shell profile files to configure on this OS.
POSIX_PROFILE_TARGETS=""
add_posix_target() {
    _apt_p="$1"
    case "
$POSIX_PROFILE_TARGETS
" in
        *"
$_apt_p
"*)
            ;;
        *)
            if [ -z "$POSIX_PROFILE_TARGETS" ]; then
                POSIX_PROFILE_TARGETS="$_apt_p"
            else
                POSIX_PROFILE_TARGETS="${POSIX_PROFILE_TARGETS}
$_apt_p"
            fi
            ;;
    esac
}

is_user_shell() {
    [ "$ACTIVE_SHELL" = "$1" ] || [ "$LOGIN_SHELL" = "$1" ]
}

select_shell_targets() {
    _sst_os="$1"
    POSIX_PROFILE_TARGETS=""
    WANT_FISH_TARGET=0

    if [ "$_sst_os" = "macos" ]; then
        if is_user_shell "bash"; then
            if [ -f "$HOME/.bash_profile" ]; then
                add_posix_target "$HOME/.bash_profile"
            elif [ -f "$HOME/.profile" ]; then
                add_posix_target "$HOME/.profile"
            else
                add_posix_target "$HOME/.bash_profile"
            fi
        elif [ -f "$HOME/.bash_profile" ]; then
            add_posix_target "$HOME/.bash_profile"
        fi
        if [ -f "$HOME/.bashrc" ]; then
            add_posix_target "$HOME/.bashrc"
        fi
    else
        if is_user_shell "bash" || [ -f "$HOME/.bashrc" ]; then
            add_posix_target "$HOME/.bashrc"
        fi
        if [ -f "$HOME/.bash_profile" ]; then
            add_posix_target "$HOME/.bash_profile"
        fi
    fi

    if is_user_shell "zsh" || [ -f "$ZSHRC_PATH" ]; then
        add_posix_target "$ZSHRC_PATH"
    fi

    if is_user_shell "fish" || [ -d "$FISH_CONFIG_ROOT" ] || command -v fish >/dev/null 2>&1; then
        WANT_FISH_TARGET=1
    fi

    if [ -f "$HOME/.profile" ]; then
        add_posix_target "$HOME/.profile"
    elif [ -z "$POSIX_PROFILE_TARGETS" ] && [ "$WANT_FISH_TARGET" -eq 0 ]; then
        add_posix_target "$HOME/.profile"
    fi
}

ensure_posix_profile_block() {
    _epp_file="$1"
    _epp_tmp="$2"
    _epp_qdir="$(posix_single_quote "$INSTALL_DIR")"
    _epp_dir="$(dirname "$_epp_file")"

    if [ -f "$_epp_file" ] \
        && grep -Fq "$MARKER_START" "$_epp_file" 2>/dev/null \
        && grep -Fq "$MARKER_END" "$_epp_file" 2>/dev/null; then
        if grep -Fq "export PATH=${_epp_qdir}:" "$_epp_file" 2>/dev/null; then
            return 0
        fi
        if ! strip_blip_block_to_file "$_epp_file" "$_epp_tmp" 2>/dev/null \
            || ! ( cat "$_epp_tmp" > "$_epp_file" ) 2>/dev/null; then
            return 1
        fi
    fi

    if ! mkdir -p "$_epp_dir" 2>/dev/null; then
        return 1
    fi

    _epp_prefix=""
    if [ -f "$_epp_file" ] && [ -s "$_epp_file" ]; then
        _epp_last="$(tail -c 1 "$_epp_file" 2>/dev/null || printf 'x')"
        if [ -n "$_epp_last" ]; then
            _epp_prefix="

"
        else
            _epp_prefix="
"
        fi
    fi

    # shellcheck disable=SC2016
    if (
        printf '%s%s\n' "$_epp_prefix" "$MARKER_START"
        printf 'case ":$PATH:" in\n'
        printf '    *:%s:*) ;;\n' "$_epp_qdir"
        printf '    *) export PATH=%s:"$PATH" ;;\n' "$_epp_qdir"
        printf 'esac\n'
        printf '%s\n' "$MARKER_END"
    ) >> "$_epp_file" 2>/dev/null; then
        return 0
    fi
    return 1
}

ensure_fish_profile_file() {
    _efp_tmp="$1"
    _efp_qdir="$(fish_single_quote "$INSTALL_DIR")"
    _efp_dir="$(dirname "$FISH_CONF_PATH")"

    # shellcheck disable=SC2016
    (
        printf '%s\n' "$MARKER_START"
        printf 'if not contains -- %s $PATH\n' "$_efp_qdir"
        printf '    if type -q fish_add_path\n'
        printf '        fish_add_path -g --path -- %s; or true\n' "$_efp_qdir"
        printf '    else if test -d %s\n' "$_efp_qdir"
        printf '        set -gx PATH %s $PATH\n' "$_efp_qdir"
        printf '    end\n'
        printf 'end\n'
        printf '%s\n' "$MARKER_END"
    ) > "$_efp_tmp"

    if [ -f "$FISH_CONF_PATH" ] && cmp -s "$_efp_tmp" "$FISH_CONF_PATH" 2>/dev/null; then
        return 0
    fi

    if mkdir -p "$_efp_dir" 2>/dev/null && ( cat "$_efp_tmp" > "$FISH_CONF_PATH" ) 2>/dev/null; then
        return 0
    fi
    return 1
}

if [ "$UNINSTALL" -eq 1 ]; then
    UNINSTALL_TMP=''
    if [ "$DRY_RUN" -eq 0 ] && [ "$NO_MODIFY_PATH" -eq 0 ]; then
        UNINSTALL_TMP="$(mktemp -d "${TMPDIR:-/tmp}/blip-uninstall.XXXXXX")"
        trap 'rm -rf "$UNINSTALL_TMP"' EXIT INT TERM
    fi
    print_header
    if [ -e "$INSTALL_DIR/$PROG" ]; then
        if [ "$DRY_RUN" -eq 1 ]; then
            row 'Would remove' "$INSTALL_DIR/$PROG"
        else
            rm -f "$INSTALL_DIR/$PROG"
            ok_row 'Removed' "$INSTALL_DIR/$PROG"
        fi
    else
        note_row 'Not found' "blip is not installed in $INSTALL_DIR"
    fi
    if [ -e "$MAN_PATH" ]; then
        if [ "$DRY_RUN" -eq 1 ]; then
            row 'Would remove' "$MAN_PATH"
        else
            rm -f "$MAN_PATH"
            ok_row 'Removed' "$MAN_PATH"
        fi
    fi
    for comp_candidate in "$BASH_COMP_PATH" "$ZSH_COMP_PATH" "$FISH_COMP_PATH"; do
        if [ -e "$comp_candidate" ]; then
            if [ "$DRY_RUN" -eq 1 ]; then
                row 'Would remove' "$(pretty_path "$comp_candidate")"
            else
                rm -f "$comp_candidate"
                ok_row 'Removed' "$(pretty_path "$comp_candidate")"
            fi
        fi
    done
    if [ -e "$DESKTOP_PATH" ]; then
        if [ "$DRY_RUN" -eq 1 ]; then
            row 'Would remove' "$DESKTOP_PATH"
        else
            rm -f "$DESKTOP_PATH"
            ok_row 'Removed' "$DESKTOP_PATH"
        fi
    fi
    if [ -e "$DESKTOP_ICON_PATH" ]; then
        if [ "$DRY_RUN" -eq 1 ]; then
            row 'Would remove' "$DESKTOP_ICON_PATH"
        else
            rm -f "$DESKTOP_ICON_PATH"
            ok_row 'Removed' "$DESKTOP_ICON_PATH"
        fi
    fi
    if [ "$NO_MODIFY_PATH" -eq 0 ]; then
        if [ -f "$FISH_CONF_PATH" ] && grep -Fq "$MARKER_START" "$FISH_CONF_PATH" 2>/dev/null; then
            if [ "$DRY_RUN" -eq 1 ]; then
                row 'Would remove' "$(pretty_path "$FISH_CONF_PATH")"
            else
                rm -f "$FISH_CONF_PATH"
                ok_row 'Removed' "$(pretty_path "$FISH_CONF_PATH")"
            fi
        fi
        for rc_candidate in \
            "$HOME/.bashrc" \
            "$HOME/.bash_profile" \
            "$ZSHRC_PATH" \
            "$HOME/.profile"; do
            remove_posix_profile_block "$rc_candidate" "${UNINSTALL_TMP:-/tmp}/rc.clean" || true
        done
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
        printf '\n'
        printf '  %s\n\n' "$(dim 'Dry run: nothing was removed.')"
        exit 0
    fi
    printf '\n'
    printf '  %s\n' "$(dim "Saved history was left in place: $HOME/.blip/history.db")"
    printf '  %s\n' "$(dim 'Remove it too with: rm -rf ~/.blip')"
    printf '\n'
    printf '  %s\n' "$(accent "Thanks for using blip $SYM_HEART")"
    printf '\n'
    exit 0
fi

OS_NAME="$(uname -s)"
case "$OS_NAME" in
    Darwin)
        OS_NAME="macos"
        ;;
    Linux)
        OS_NAME="linux"
        ;;
    *)
        die "unsupported operating system: $OS_NAME (blip supports macOS and Linux)"
        ;;
esac

MACHINE="$(uname -m)"
if [ "$OS_NAME" = "macos" ]; then
    # Prefer the native arm64 build even when this script runs under Rosetta.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = "1" ]; then
        ARCH="arm64"
    else
        case "$MACHINE" in
            arm64)
                ARCH="arm64"
                ;;
            x86_64)
                ARCH="x86_64"
                ;;
            *)
                die "unsupported macOS architecture: $MACHINE"
                ;;
        esac
    fi
else
    case "$MACHINE" in
        x86_64|amd64)
            ARCH="x86_64"
            ;;
        aarch64|arm64)
            ARCH="aarch64"
            ;;
        *)
            die "unsupported Linux architecture: $MACHINE. Build from source with: cargo install --git https://github.com/${REPO}"
            ;;
    esac
fi

ASSET="blip-${OS_NAME}-${ARCH}"
if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi
ASSET_URL="${BASE_URL}/${ASSET}"
SUMS_URL="${BASE_URL}/SHA256SUMS"

PATH_ALREADY_HAS_DIR=0
if path_has_dir "$INSTALL_DIR"; then
    PATH_ALREADY_HAS_DIR=1
fi

if [ "$DRY_RUN" -eq 1 ]; then
    print_header
    row 'Platform' "$OS_NAME $ARCH"
    row 'Asset' "$ASSET"
    row 'Release' "$VERSION"
    row 'URL' "$ASSET_URL"
    row 'Checksums' "$SUMS_URL"
    row 'Install dir' "$INSTALL_DIR"
    row 'Man page' "$MAN_PATH"
    if [ "$OS_NAME" = "linux" ]; then
        if [ "$NO_DESKTOP" -eq 1 ]; then
            row 'Desktop' 'skipped (--no-desktop)'
        else
            row 'Desktop' "$DESKTOP_PATH"
        fi
    fi
    if [ "$NO_MODIFY_PATH" -eq 1 ]; then
        row 'PATH' 'skipped (--no-modify-path)'
    elif [ "$PATH_ALREADY_HAS_DIR" -eq 1 ]; then
        row 'PATH' "already contains $(pretty_path "$INSTALL_DIR")"
    else
        select_shell_targets "$OS_NAME"
        dry_targets=""
        if [ -n "$POSIX_PROFILE_TARGETS" ]; then
            while IFS= read -r t; do
                [ -n "$t" ] || continue
                pt="$(pretty_path "$t")"
                dry_targets="${dry_targets:+$dry_targets, }$pt"
            done <<EOF
$POSIX_PROFILE_TARGETS
EOF
        fi
        if [ "$WANT_FISH_TARGET" -eq 1 ]; then
            pt="$(pretty_path "$FISH_CONF_PATH")"
            dry_targets="${dry_targets:+$dry_targets, }$pt"
        fi
        row 'PATH' "would configure ${dry_targets:-shell profile}"
    fi
    if [ -e "$INSTALL_DIR/$PROG" ]; then
        row 'Installed' "$("$INSTALL_DIR/$PROG" --version 2>/dev/null || echo 'present')"
    fi
    printf '\n'
    printf '  %s\n' "$(dim 'Dry run: nothing was downloaded or installed.')"
    exit 0
fi

TMPDIR="$(mktemp -d "${TMPDIR:-/tmp}/blip-install.XXXXXX")"
STAGE_BIN=""
cleanup() {
    rm -rf "$TMPDIR"
    if [ -n "${STAGE_BIN:-}" ] && [ -e "$STAGE_BIN" ]; then
        rm -f "$STAGE_BIN" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 --retry 3 --retry-delay 2 \
            --connect-timeout 10 "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        _wget_help="$(wget --help 2>&1 || true)"
        case "$_wget_help" in
            *--https-only*)
                wget -q --https-only --timeout=15 --tries=3 -O "$2" "$1"
                ;;
            *)
                case "$1" in
                    https://*)
                        wget -q -T 15 -O "$2" "$1"
                        ;;
                    *)
                        die "refusing non-HTTPS download URL: $1"
                        ;;
                esac
                ;;
        esac
    else
        die "curl or wget is required"
    fi
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print tolower($1) }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print tolower($1) }'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | awk '{ print tolower($NF) }'
    else
        die "sha256sum, shasum, or openssl is required to verify checksums"
    fi
}

PREV_VERSION=''
if [ -x "$INSTALL_DIR/$PROG" ]; then
    PREV_VERSION="$("$INSTALL_DIR/$PROG" --version 2>/dev/null || true)"
fi

print_header
row 'Platform' "$OS_NAME $ARCH"
row 'Asset' "$ASSET"
row 'Release' "$VERSION"
printf '\n'

row 'Download' "$ASSET"
fetch "$ASSET_URL" "$TMPDIR/$ASSET"
fetch "$SUMS_URL" "$TMPDIR/SHA256SUMS"

BYTES="$(wc -c < "$TMPDIR/$ASSET" | tr -d '[:space:]')"
SIZE="$(awk -v b="$BYTES" 'BEGIN { printf "%.1f MB", b / 1048576 }')"

EXPECTED="$(awk -v name="$ASSET" '{
    f = $2
    sub(/^\*/, "", f)
    if (f == name) {
        print tolower($1)
        exit
    }
}' "$TMPDIR/SHA256SUMS")"
if [ -z "$EXPECTED" ]; then
    die "checksum for $ASSET was not found in SHA256SUMS"
fi
if [ "${#EXPECTED}" -ne 64 ]; then
    die "malformed SHA-256 checksum in SHA256SUMS for $ASSET"
fi
case "$EXPECTED" in
    *[!0-9a-f]*)
        die "malformed SHA-256 checksum in SHA256SUMS for $ASSET"
        ;;
esac
ACTUAL="$(sha256_file "$TMPDIR/$ASSET")"
if [ "$ACTUAL" != "$EXPECTED" ]; then
    die "checksum mismatch for $ASSET (expected $EXPECTED, got $ACTUAL)"
fi
ok_row 'Checksum' "verified ($SIZE)"

chmod +x "$TMPDIR/$ASSET"

if [ "$OS_NAME" = "macos" ]; then
    xattr -d com.apple.quarantine "$TMPDIR/$ASSET" 2>/dev/null || true
    if command -v codesign >/dev/null 2>&1; then
        codesign --verify "$TMPDIR/$ASSET" >/dev/null 2>&1 \
            || die "downloaded macOS binary failed code signature verification"
        ok_row 'Signature' 'verified'
    fi
fi

if ! RUN_OUTPUT="$("$TMPDIR/$ASSET" --version 2>&1)"; then
    die "downloaded $ASSET failed to run on this system: ${RUN_OUTPUT:-unknown error}. Build from source with: cargo install --git https://github.com/${REPO}"
fi
ok_row 'Binary' "$RUN_OUTPUT"

if ! mkdir -p "$INSTALL_DIR" 2>/dev/null; then
    die "could not create $INSTALL_DIR (set BLIP_INSTALL_DIR to a writable directory)"
fi
if ! STAGE_BIN="$(mktemp "$INSTALL_DIR/.${PROG}.tmp.XXXXXX" 2>/dev/null)"; then
    STAGE_BIN=""
    die "could not stage binary in $INSTALL_DIR (set BLIP_INSTALL_DIR to a writable directory)"
fi
if ! cp "$TMPDIR/$ASSET" "$STAGE_BIN" 2>/dev/null \
    || ! chmod 0755 "$STAGE_BIN" 2>/dev/null \
    || ! mv -f "$STAGE_BIN" "$INSTALL_DIR/$PROG" 2>/dev/null; then
    rm -f "$STAGE_BIN" 2>/dev/null || true
    die "could not install to $INSTALL_DIR (set BLIP_INSTALL_DIR to a writable directory)"
fi
STAGE_BIN=""
ok_row 'Installed' "$INSTALL_DIR/$PROG"

if "$INSTALL_DIR/$PROG" --man > "$TMPDIR/${PROG}.1" 2>/dev/null \
    && mkdir -p "$MAN_DIR/man1" 2>/dev/null \
    && install -m 0644 "$TMPDIR/${PROG}.1" "$MAN_PATH" 2>/dev/null; then
    ok_row 'Man page' "$MAN_PATH"
else
    note_row 'Man page' "could not write to $MAN_PATH (run: blip --man)"
fi

INSTALLED_COMPS=""
if "$INSTALL_DIR/$PROG" --completions bash > "$TMPDIR/${PROG}.bash" 2>/dev/null \
    && mkdir -p "$(dirname "$BASH_COMP_PATH")" 2>/dev/null \
    && install -m 0644 "$TMPDIR/${PROG}.bash" "$BASH_COMP_PATH" 2>/dev/null; then
    INSTALLED_COMPS="bash"
fi
if is_user_shell "zsh" || [ -f "$ZSHRC_PATH" ] || command -v zsh >/dev/null 2>&1; then
    if "$INSTALL_DIR/$PROG" --completions zsh > "$TMPDIR/_${PROG}" 2>/dev/null \
        && mkdir -p "$(dirname "$ZSH_COMP_PATH")" 2>/dev/null \
        && install -m 0644 "$TMPDIR/_${PROG}" "$ZSH_COMP_PATH" 2>/dev/null; then
        INSTALLED_COMPS="${INSTALLED_COMPS:+$INSTALLED_COMPS, }zsh"
    fi
fi
if is_user_shell "fish" || [ -d "$FISH_CONFIG_ROOT" ] || command -v fish >/dev/null 2>&1; then
    if "$INSTALL_DIR/$PROG" --completions fish > "$TMPDIR/${PROG}.fish" 2>/dev/null \
        && mkdir -p "$(dirname "$FISH_COMP_PATH")" 2>/dev/null \
        && install -m 0644 "$TMPDIR/${PROG}.fish" "$FISH_COMP_PATH" 2>/dev/null; then
        INSTALLED_COMPS="${INSTALLED_COMPS:+$INSTALLED_COMPS, }fish"
    fi
fi
if [ -n "$INSTALLED_COMPS" ]; then
    ok_row 'Completions' "$INSTALLED_COMPS"
fi

if [ "$OS_NAME" = "linux" ]; then
    if [ "$NO_DESKTOP" -eq 1 ]; then
        note_row 'Desktop' 'skipped (--no-desktop)'
    elif "$INSTALL_DIR/$PROG" --install-desktop >/dev/null 2>&1; then
        ok_row 'Desktop' "$DESKTOP_PATH"
    else
        note_row 'Desktop' "could not write to $DESKTOP_PATH (run: blip --install-desktop)"
    fi
fi

if [ -n "$PREV_VERSION" ] && [ "$PREV_VERSION" != "$RUN_OUTPUT" ]; then
    ok_row 'Updated' "$PREV_VERSION $SYM_ARROW $RUN_OUTPUT"
fi

# Warn if a different blip binary earlier on PATH would shadow this install.
EXISTING_BIN="$(command -v "$PROG" 2>/dev/null || true)"
if [ -n "$EXISTING_BIN" ] && [ "$EXISTING_BIN" != "$INSTALL_DIR/$PROG" ] \
    && ! [ "$EXISTING_BIN" -ef "$INSTALL_DIR/$PROG" ]; then
    note_row 'Shadowed' "another blip exists earlier on PATH: $EXISTING_BIN"
fi

# Configure shell PATH profiles when needed.
CONFIGURED_PROFILES=""
case "$INSTALL_DIR" in
    *:*)
        note_row 'PATH' "cannot auto-configure PATH because BLIP_INSTALL_DIR contains ':'"
        ;;
    *)
        if [ "$NO_MODIFY_PATH" -eq 1 ]; then
            if [ "$PATH_ALREADY_HAS_DIR" -eq 0 ]; then
                note_row 'PATH' "skipped (--no-modify-path); $(pretty_path "$INSTALL_DIR") is not on PATH"
            fi
        elif [ "$PATH_ALREADY_HAS_DIR" -eq 1 ]; then
            # Current PATH already includes INSTALL_DIR; avoid cluttering POSIX dotfiles,
            # while still ensuring Fish has conf.d/blip.fish if Fish is actively configured.
            if [ "$INSTALL_DIR" != "/usr/local/bin" ] \
                && [ "$INSTALL_DIR" != "/usr/bin" ] \
                && [ "$INSTALL_DIR" != "/bin" ] \
                && { is_user_shell "fish" || [ -d "$FISH_CONFIG_ROOT" ]; }; then
                ensure_fish_profile_file "$TMPDIR/blip.fish" || true
            fi
        else
            select_shell_targets "$OS_NAME"
            if [ -n "$POSIX_PROFILE_TARGETS" ]; then
                while IFS= read -r target_rc; do
                    [ -n "$target_rc" ] || continue
                    if ensure_posix_profile_block "$target_rc" "$TMPDIR/rc.clean"; then
                        pt="$(pretty_path "$target_rc")"
                        CONFIGURED_PROFILES="${CONFIGURED_PROFILES:+$CONFIGURED_PROFILES, }$pt"
                    fi
                done <<EOF
$POSIX_PROFILE_TARGETS
EOF
            fi
            if [ "$WANT_FISH_TARGET" -eq 1 ]; then
                if ensure_fish_profile_file "$TMPDIR/blip.fish"; then
                    pt="$(pretty_path "$FISH_CONF_PATH")"
                    CONFIGURED_PROFILES="${CONFIGURED_PROFILES:+$CONFIGURED_PROFILES, }$pt"
                fi
            fi
            if [ -n "$CONFIGURED_PROFILES" ]; then
                ok_row 'PATH' "configured $(pretty_path "$INSTALL_DIR") ($CONFIGURED_PROFILES)"
            else
                note_row 'PATH' "could not update shell profile for $(pretty_path "$INSTALL_DIR")"
            fi
        fi
        ;;
esac

printf '\n'
print_quick_start
printf '\n'
printf '  %s %s\n' "$(heading 'History')" "$(dim "$HOME/.blip/history.db")"
printf '  %s %s\n' "$(heading 'Uninstall')" "$(dim 'removes the binary, keeps your history')"
print_uninstall_hint
printf '\n'
print_footer
printf '\n'
printf '  %s\n' "$(down "$SYM_OK") $(strong 'blip is ready.')"

format_source_target() {
    _fst_raw="$1"
    _fst_shell="$2"
    _fst_pretty="$(pretty_path "$_fst_raw")"
    # shellcheck disable=SC2088
    case "$_fst_pretty" in
        "~/"*)
            case "$_fst_pretty" in
                *" "*|*"'"*)
                    if [ "$_fst_shell" = "fish" ]; then
                        fish_single_quote "$_fst_raw"
                    else
                        posix_single_quote "$_fst_raw"
                    fi
                    ;;
                *)
                    printf '%s' "$_fst_pretty"
                    ;;
            esac
            ;;
        *)
            if [ "$_fst_shell" = "fish" ]; then
                fish_single_quote "$_fst_raw"
            else
                posix_single_quote "$_fst_raw"
            fi
            ;;
    esac
}

if [ "$PATH_ALREADY_HAS_DIR" -eq 0 ]; then
    printf '\n'
    if [ -n "$CONFIGURED_PROFILES" ]; then
        RELOAD_CMD=""
        if [ "$USER_SHELL" = "fish" ] && [ -f "$FISH_CONF_PATH" ]; then
            RELOAD_CMD="source $(format_source_target "$FISH_CONF_PATH" fish)"
        elif [ "$USER_SHELL" = "zsh" ] && [ -f "$ZSHRC_PATH" ]; then
            RELOAD_CMD="source $(format_source_target "$ZSHRC_PATH" zsh)"
        elif [ "$OS_NAME" = "macos" ] && [ "$USER_SHELL" = "bash" ] && [ -f "$HOME/.bash_profile" ]; then
            RELOAD_CMD="source ~/.bash_profile"
        elif [ -f "$HOME/.bashrc" ]; then
            RELOAD_CMD="source ~/.bashrc"
        elif [ -f "$HOME/.profile" ]; then
            RELOAD_CMD="source ~/.profile"
        fi
        note_row 'Next step' 'Open a new terminal tab, or run in this shell:'
        if [ -n "$RELOAD_CMD" ]; then
            printf '      %s\n' "$(accent "$RELOAD_CMD")"
        else
            # shellcheck disable=SC2016
            printf '      %s\n' "$(accent "export PATH=$(posix_single_quote "$INSTALL_DIR"):\"\$PATH\"")"
        fi
    else
        note_row 'Next step' "Add $(pretty_path "$INSTALL_DIR") to your PATH:"
        if [ "$USER_SHELL" = "fish" ]; then
            printf '      %s\n' "$(accent "fish_add_path $(fish_single_quote "$INSTALL_DIR")")"
        else
            # shellcheck disable=SC2016
            printf '      %s\n' "$(accent "export PATH=$(posix_single_quote "$INSTALL_DIR"):\"\$PATH\"")"
        fi
    fi
fi
printf '\n'
