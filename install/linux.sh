#!/bin/sh
# Installs naTiVeFS on Linux: picks the package for this distribution, or a copy in ~/.local/bin elsewhere.
# The download is checked against its minisign signature; a mismatch stops, an impossible check warns in red.
#   curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh
#   ... | sh -s -- --portable     always the copy in ~/.local/bin (no root, updates itself)
#   ... | sh -s -- --headless       only the command line client with its full-screen terminal interface, for
#                                   servers: one static file, no root, no package manager (~/.local/bin, or
#                                   /usr/local/bin when run as root)
#   ... | sh -s -- --headless-mini  the same without the interface (smallest; AI agents and scripts)
# Termux (Android): only the headless builds exist there; --headless is the default and they go to $PREFIX/bin.
set -eu

REPO=TomasekValla/naTiVeFS
KEY=RWSQa45JZ1TSMKJ+gVjv+fsOf40z6FcRFMCMz2CplMxl40yszLg0URRu
portable=0
headless=""
for a in "$@"; do
    case "$a" in
        --portable) portable=1 ;;
        --headless) headless=headless-no-app ;;
        --headless-mini) headless=headless-mini-no-tui-no-app ;;
        *) printf 'naTiVeFS: unknown option %s (use --portable, --headless or --headless-mini)\n' "$a" >&2; exit 1 ;;
    esac
done
termux=0
case "${PREFIX:-}" in *com.termux*) termux=1 ;; esac
[ -n "${TERMUX_VERSION:-}" ] && termux=1
if [ "$termux" = 1 ] && [ -z "$headless" ]; then
    [ "$portable" = 1 ] && printf 'naTiVeFS: the app does not run in Termux; installing the command line client instead.\n'
    headless=headless-no-app
fi
[ -n "$headless" ] && portable=1

say() { printf '%s\n' "$*"; }
die() { say "naTiVeFS: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "this needs $1"; }

# Signature check of a release file against its .minisig (prints "verified", "mismatch", or why it could not run).
# minisign when installed, else OpenSSL 3 (Ed25519 on raw data + BLAKE2b-512); LibreSSL (macOS) has neither.
# Every step may fail on a malformed signature file: that is a "mismatch", never an abort or a "could not check".
b64d() { base64 -d 2>/dev/null || base64 -D 2>/dev/null || :; }
# the signed ("trusted") comment must name exactly this file ($2), so no other signed file can be passed off as it
signed_name_ok() {
    t=$(printf '\t')
    c=$(sed -n 3p "$1" | tr -d '\r' | sed 's/^trusted comment: //') || return 1
    case "$t$c$t" in *"${t}file:$2$t"*) return 0 ;; *) return 1 ;; esac
}
check_signature() {
    if command -v minisign >/dev/null 2>&1; then
        if minisign -Vm "$1" -x "$2" -P "$KEY" >/dev/null 2>&1 && signed_name_ok "$2" "$3"; then echo verified; else echo mismatch; fi
        return 0
    fi
    ossl=""
    for o in openssl /opt/homebrew/opt/openssl@3/bin/openssl /usr/local/opt/openssl@3/bin/openssl; do
        command -v "$o" >/dev/null 2>&1 || continue
        "$o" version 2>/dev/null | grep -q '^OpenSSL [3-9]' || continue
        "$o" list -digest-algorithms 2>/dev/null | grep -qi 'blake2b512' || continue
        "$o" list -public-key-algorithms 2>/dev/null | grep -qi 'ed25519' || continue
        ossl=$o
        break
    done
    [ -n "$ossl" ] || { echo "neither minisign nor OpenSSL 3 is installed"; return 0; }
    v=$(mktemp -d) || { echo error; return 0; }
    printf '%s' "$KEY" | b64d > "$v/pk" || :
    sed -n 2p "$2" | tr -d '\r' | b64d > "$v/sg" || :
    if [ "$(wc -c < "$v/pk")" -ne 42 ] || [ "$(wc -c < "$v/sg")" -ne 74 ]; then rm -rf "$v"; echo mismatch; return 0; fi
    # the signature must come from our key (same key id)
    if [ "$(od -An -tx1 -j2 -N8 "$v/pk")" != "$(od -An -tx1 -j2 -N8 "$v/sg")" ]; then rm -rf "$v"; echo mismatch; return 0; fi
    # public key as PEM: the fixed Ed25519 SubjectPublicKeyInfo prefix + the 32 key bytes
    { printf '\060\052\060\005\006\003\053\145\160\003\041\000'; tail -c 32 "$v/pk"; } > "$v/pk.der"
    { echo "-----BEGIN PUBLIC KEY-----"; base64 < "$v/pk.der" | tr -d '\n'; echo; echo "-----END PUBLIC KEY-----"; } > "$v/pk.pem"
    tail -c 64 "$v/sg" > "$v/sig"
    case "$(head -c 2 "$v/sg")" in
        ED) "$ossl" dgst -blake2b512 -binary "$1" > "$v/msg" || { rm -rf "$v"; echo "OpenSSL could not hash the file"; return 0; } ;;
        Ed) cp "$1" "$v/msg" ;;
        *) rm -rf "$v"; echo mismatch; return 0 ;;
    esac
    # the trusted comment (file name, time) is covered by the global signature over signature + comment
    sed -n 3p "$2" | tr -d '\r\n' | sed 's/^trusted comment: //' > "$v/comment"
    sed -n 4p "$2" | tr -d '\r' | b64d > "$v/global" || :
    cat "$v/sig" "$v/comment" > "$v/both"
    if "$ossl" pkeyutl -verify -pubin -inkey "$v/pk.pem" -rawin -in "$v/msg" -sigfile "$v/sig" >/dev/null 2>&1 \
        && "$ossl" pkeyutl -verify -pubin -inkey "$v/pk.pem" -rawin -in "$v/both" -sigfile "$v/global" >/dev/null 2>&1 \
        && signed_name_ok "$2" "$3"; then
        echo verified
    else
        echo mismatch
    fi
    rm -rf "$v"
}

# Big red warning when the download could not be checked; the install goes on at the user's own risk.
warn_unverified() {
    r=$(printf '\033[1;31m'); n=$(printf '\033[0m')
    [ -t 2 ] || { r=""; n=""; }
    {
        echo
        echo "${r}!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!${n}"
        echo "${r} WARNING: this copy of naTiVeFS could NOT be verified (no tool to check signatures here).${n}"
        echo "${r} Reason: $1${n}"
        echo "${r} It was downloaded and installed anyway. You use an unverified copy at your own risk.${n}"
        echo "${r} To check it next time, install minisign or OpenSSL 3 ($2) and run this again,${n}"
        echo "${r} or download it from https://github.com/$REPO/releases and verify the .minisig yourself.${n}"
        echo "${r}!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!${n}"
        echo
    } >&2
}

# ── terminal look (the same block in linux.sh and macos.sh) ──
# In a terminal: the logo, a gradient progress bar with speed and time left, ticked steps; the style of naTiVeFS-cli.
# Anywhere else (pipes, logs, AI agents, NO_COLOR, TERM=dumb): plain lines without any control codes.
fancy=0
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ] && command -v awk >/dev/null 2>&1; then fancy=1; fi
cols=80
esc=$(printf '\033')
if [ "$fancy" = 1 ]; then
    # stdin is the script itself (curl | sh), so the size comes from the terminal
    c=$( { stty size </dev/tty; } 2>/dev/null | awk '{ print $2 }') || c=""
    case "$c" in "" | 0 | *[!0-9]*) c=$(tput cols 2>/dev/null) || c="" ;; esac
    case "$c" in "" | 0 | *[!0-9]*) ;; *) cols=$c ;; esac
fi
true=0
case "${COLORTERM:-}:${TERM:-}:${TERM_PROGRAM:-}:${WT_SESSION:+wt}:${TERMUX_VERSION:+termux}" in
    *truecolor* | *24bit* | *direct* | *kitty* | *alacritty* | *vscode* | *iTerm* | *WezTerm* | *ghostty* | *:wt:* | *termux*) true=1 ;;
esac
paint() { # paint <r> <g> <b>: the colour code, 24-bit or the nearest of 256
    [ "$fancy" = 1 ] || return 0
    if [ "$true" = 1 ]; then printf '\033[38;2;%d;%d;%dm' "$1" "$2" "$3"; return 0; fi
    awk -v r="$1" -v g="$2" -v b="$3" 'function q(v) { return v < 48 ? 0 : v < 115 ? 1 : int((v - 35) / 40) }
        BEGIN { printf "\033[38;5;%dm", 16 + 36 * q(r) + 6 * q(g) + q(b) }'
}
c_ok=$(paint 47 255 196); c_dim=$(paint 154 166 189); c_text=$(paint 232 236 244); c_link=$(paint 176 131 255); c_bad=$(paint 255 107 107)
c_off=""; c_bold=""
[ "$fancy" = 1 ] && { c_off="${esc}[0m"; c_bold="${esc}[1m"; }

# shared awk: colours, the gradient and sizes
awk_ui='
function q(v) { return v < 48 ? 0 : v < 115 ? 1 : int((v - 35) / 40) }
function fg(r, g, b) { return tc ? sprintf("\033[38;2;%d;%d;%dm", r, g, b) : sprintf("\033[38;5;%dm", 16 + 36 * q(r) + 6 * q(g) + q(b)) }
function grad(t) { return fg(132 * t + 0.5, 230 - 145 * t + 0.5, 189 + 66 * t + 0.5) }
function size(b) { return b < 1024 ? sprintf("%d B", b) : b < 1048576 ? sprintf("%.2f KB", b / 1024) : sprintf("%.2f MB", b / 1048576) }
function secs(s) { return s < 59.5 ? sprintf("%.0fs", s) : sprintf("%dm %ds", int(s / 60), s % 60) }
'

# header <what is installed>: the logo (in two halves on a phone, one line where even that does not fit), then what is
# going on
header() {
    [ "$fancy" = 1 ] || return 0
    awk -v tc="$true" -v cols="$cols" -v cli="${headless:+1}" "$awk_ui"'
    function big(from, to,    i, x, ch, line) { # columns from..to of the logo; the gradient runs over what is drawn
        for (i = 1; i <= 7; i++) {
            line = "  "
            for (x = from; x <= to; x++) { ch = substr(row[i], x, 1); line = line (ch == " " ? "" : grad((x - 1) / (w - 1))) g[ch] }
            print line "\033[0m"
        }
    }
    BEGIN {
        row[1] = "                ########b##b##b   ##b        #######b#######b       ######b##b     ##b"
        row[2] = "######b ######b c==##a==dc=d##|   ##| #####b ##a====d##a====d      ##a====d##|     ##|"
        row[3] = "##a==##bc====##b   ##|   ##b##|   ##|##a==##b#####b  #######b      ##|     ##|     ##|"
        row[4] = "##|  ##| ######|   ##|   ##|##|   ##|#######|##a==d  c====##|#####b##|     ##|     ##|"
        row[5] = "##|  ##|##a==##|   ##|   ##|c##b ##ad##a====d##|          ##|c====d##|     ##|     ##|"
        row[6] = "##|  ##|c######|   ##|   ##| c####ad c######b##|     #######|      c######b#######b##|"
        row[7] = "c=d  c=d c=====d   c=d   c=d  c===d   c=====dc=d     c======d       c=====dc======dc=d"
        # the letters are drawn from plain ASCII, so any awk and any locale can cut them into columns
        g["#"] = "█"; g["a"] = "╔"; g["b"] = "╗"; g["c"] = "╚"; g["d"] = "╝"; g["="] = "═"; g["|"] = "║"; g[" "] = " "
        w = cli ? 86 : 61
        if (cols < w + 4) w = 61
        print ""
        if (cols >= w + 4) { big(1, w); print "" }
        else if (cols >= 37) { big(1, 28); big(29, 61); print "" }
        else {
            name = cli ? "naTiVeFS-CLI" : "naTiVeFS"; n = length(name); line = "  \033[1m"
            for (x = 1; x <= n; x++) line = line grad((x - 1) / (n - 1)) substr(name, x, 1)
            print line "\033[0m"
        }
    }'
    what=$1
    [ "$cols" -ge 56 ] || what=${1#Installing }
    printf '  %s%s%s\n\n' "$c_dim" "$what" "$c_off"
}

# step <fancy label> <fancy detail> <plain line>: one finished step
step() {
    if [ "$fancy" = 1 ]; then printf '  %s✓%s %s%s%s  %s%s%s\n' "$c_ok" "$c_off" "$c_bold$c_text" "$1" "$c_off" "$c_dim" "$2" "$c_off"
    elif [ -n "$3" ]; then printf '%s\n' "$3"; fi
}
note() { if [ "$fancy" = 1 ]; then printf '  %s·%s %s\n' "$c_link" "$c_off" "$*"; else printf '%s\n' "$*"; fi; }

now_ms() { # milliseconds where date knows them (not on every Mac), else whole seconds
    n=$(date +%s%N 2>/dev/null) || n=""
    case "$n" in "" | *[!0-9]*) n=$(date +%s)000 ;; *) if [ ${#n} -gt 15 ]; then n=${n%??????}; else n=$(date +%s)000; fi ;; esac
    printf '%s' "$n"
}

# frame <bytes> <total, 0 = unknown> <elapsed ms> <first 0|1> <finished 0|1>: draws the two progress lines
frame() {
    awk -v tc="$true" -v cols="$cols" -v b="$1" -v total="$2" -v ms="$3" -v first="$4" -v fin="$5" -v st="$tmp/ui" "$awk_ui"'
    BEGIN {
        lms = 0; lb = 0; sp = 0
        if (!first && (getline line < st) > 0) { split(line, p, " "); lms = p[1]; lb = p[2]; sp = p[3] }
        close(st)
        if (ms - lms >= 80) { now = (b - lb) * 1000 / (ms - lms); sp = sp > 0 ? sp * 0.7 + now * 0.3 : now; lms = ms; lb = b }
        printf "%d %d %.0f\n", lms, lb, sp > st; close(st)
        dim = fg(154, 166, 189); track = fg(42, 48, 60); off = "\033[0m"
        w = (cols > 100 ? 100 : cols) - 2; cells = w - 30; if (cells < 4) cells = 4
        frac = fin ? 1 : total > 0 ? b / total : 0; if (!fin && frac > 0.999) frac = 0.999
        split("▏ ▎ ▍ ▌ ▋ ▊ ▉", part, " ")
        edge = tc ? "\033[48;2;42;48;60m" : "\033[48;5;236m" # the cut cell keeps the track behind it
        full = int(frac * cells); rest = int((frac * cells - full) * 8); bar = ""
        for (i = 0; i < cells; i++) {
            if (i < full) bar = bar grad(i / (cells - 1)) "█"
            else if (i == full && rest > 0) bar = bar edge grad(i / (cells - 1)) part[rest] off
            else bar = bar track "█"
        }
        if (!first) printf "\033[2A\r"
        printf "  %s%s \033[1m%s%3d%%%s  %s%s%s%s\033[K\n", bar, off, fg(232, 236, 244), frac * 100, off, dim, size(b), (total > 0 ? " / " size(total) : ""), off
        avg = ms > 0 ? b * 1000 / ms : 0
        speed = fin || sp <= 0 ? "–" : (cols < 72 ? sprintf("%.1f MB/s", sp / 1048576) : sprintf("%.1f MB/s · %.0f Mbps", sp / 1048576, sp * 8 / 1000000))
        left = fin ? "done" : (total > 0 && sp > 0) ? "ETA: " secs((total - b) / sp + 0.3) : "–"
        printf "  %sspeed%s %s%s%s", dim, off, fg(176, 131, 255), speed, off
        if (cols >= 60) printf "   %savg%s %s", dim, off, (avg > 0 ? sprintf("%.1f MB/s", avg / 1048576) : "–")
        printf "   %sTE%s %s   %s%s%s\033[K\n", dim, off, secs(ms / 1000), fg(47, 255, 196), left, off
    }'
}

# fetch <url> <file>: downloads with the live progress in a terminal, quietly elsewhere. Fails like curl does.
fetch() {
    if [ "$fancy" = 0 ]; then curl -fsSL -o "$2" "$1"; return; fi
    total=$(curl -fsSIL "$1" 2>/dev/null | tr -d '\r' | awk 'tolower($1) == "content-length:" { n = $2 } END { print n + 0 }') || total=0
    : > "$2"
    rm -f "$tmp/rc"
    # in the background: the exit code arrives in a file, the process id is for stopping it on Ctrl+C
    ( curl -fsSL -o "$2" "$1" 2>"$tmp/err" & echo $! > "$tmp/pid"; rc=0; wait $! || rc=$?; echo "$rc" > "$tmp/rc.new"; mv "$tmp/rc.new" "$tmp/rc" ) &
    printf '\033[?25l'
    t0=$(now_ms); first=1
    while [ ! -f "$tmp/rc" ]; do
        frame "$(($(wc -c < "$2")))" "$total" "$(($(now_ms) - t0))" "$first" 0
        first=0
        sleep 0.1 2>/dev/null || sleep 1
    done
    wait
    rc=$(cat "$tmp/rc"); rm -f "$tmp/pid"
    [ "$rc" != 0 ] || frame "$(($(wc -c < "$2")))" "$total" "$(($(now_ms) - t0))" "$first" 1
    printf '\033[?25h\n'
    [ "$rc" = 0 ] || cat "$tmp/err" >&2
    return "$rc"
}
# leaving in the middle: stop the download, show the cursor again, remove the temporary files
leave() {
    [ "$fancy" = 1 ] && printf '\033[?25h\033[0m'
    if [ -f "${tmp:-/nonexistent}/pid" ]; then kill "$(cat "$tmp/pid")" 2>/dev/null || :; wait || :; fi
    rm -rf "${tmp:-/nonexistent}"
}
# the closing lines after a headless install
next_steps() {
    if [ "$fancy" = 0 ]; then echo "Next: a person logs in once with: nativecli login   (AI agents: nativecli --ai-help)"; return 0; fi
    printf '\n  %sWhat next%s\n' "$c_bold$c_text" "$c_off"
    printf '  %s%s%s  %s%s%s\n' "$c_ok" "nativecli login    " "$c_off" "$c_dim" "log in, once" "$c_off"
    case "$headless" in *mini*) ;; *) printf '  %s%s%s  %s%s%s\n' "$c_ok" "nativecli          " "$c_off" "$c_dim" "open the interface" "$c_off" ;; esac
    printf '  %s%s%s  %s%s%s\n\n' "$c_ok" "nativecli --ai-help" "$c_off" "$c_dim" "for AI agents" "$c_off"
}
# ── end of the terminal look ──

need curl
need tar
case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) die "no build for $(uname -m)" ;;
esac

family=other
if [ "$portable" = 0 ] && [ -r /etc/os-release ]; then
    . /etc/os-release
    case " ${ID:-} ${ID_LIKE:-} " in
        *" arch "*) family=arch ;;
        *" debian "* | *" ubuntu "*) family=debian ;;
        *" suse "* | *" opensuse "* | *" opensuse-leap "* | *" opensuse-tumbleweed "*) family=suse ;;
        *" fedora "* | *" rhel "* | *" centos "*) family=fedora ;;
    esac
fi

# The newest stable release (pre-releases are for testers, like in the app's updater). First where github.com's own
# "latest" link leads: the API allows only 60 requests an hour per address without a login, and shared addresses
# (sandboxes, CI, offices) run into that with a 403. Then the version file in the repository, the API last.
newest_tag() {
    t=$(curl -fsS -o /dev/null -w '%{redirect_url}' "https://github.com/$REPO/releases/latest" 2>/dev/null) || t=""
    case "$t" in */releases/tag/v[0-9]*) printf '%s' "${t##*/}"; return 0 ;; esac
    t=$(curl -fsSL "https://raw.githubusercontent.com/$REPO/main/install/latest.json" 2>/dev/null \
        | sed -n 's/.*"version": *"\([0-9][^"]*\)".*/v\1/p' | head -n 1) || t=""
    if [ -n "$t" ]; then printf '%s' "$t"; return 0; fi
    curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1
}
tag=$(newest_tag)
[ -n "$tag" ] || die "could not find the newest release (is github.com reachable from here?)"

case "$family" in
    arch) file="naTiVeFS-linux-$arch-arch.pkg.tar.zst" ;;
    debian) file="naTiVeFS-linux-$arch-debian-ubuntu.deb" ;;
    fedora | suse) file="naTiVeFS-linux-$arch-fedora-opensuse.rpm" ;;
    *) file="naTiVeFS-linux-$arch-portable.tar.gz" ;;
esac

[ -n "$headless" ] && file="naTiVeFS-linux-$arch-$headless.tar.gz"

tmp=$(mktemp -d)
trap leave EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [ "$termux" = 1 ]; then where="Termux $arch"; elif [ "$family" = other ]; then where="Linux $arch"; else where="${PRETTY_NAME:-Linux} $arch"; fi
case "$headless" in "") what="the app" ;; *mini*) what="headless mini" ;; *) what="headless" ;; esac
header "Installing $tag · $what · $where"
[ "$fancy" = 1 ] || say "Downloading naTiVeFS $tag ($file)"
url="https://github.com/$REPO/releases/download/$tag/$file"
if [ -n "$headless" ]; then
    fetch "$url" "$tmp/$file" || die "$tag has no $file (the headless builds come with 1.4 and later). Nothing was installed."
else
    fetch "$url" "$tmp/$file" || die "$file could not be downloaded. Nothing was installed."
fi
# every release is signed: a missing signature is suspicious, not a missing tool, so it stops the install
curl -fsSL -o "$tmp/$file.minisig" "$url.minisig" \
    || die "the signature file could not be downloaded, so this download cannot be trusted. Nothing was installed."
result=$(check_signature "$tmp/$file" "$tmp/$file.minisig" "$file") || result=mismatch
case "$result" in
    verified) step "Signature verified" "signed by naTiVeFS" "Signature verified." ;;
    mismatch) die "the signature does NOT match: this file is not the published naTiVeFS. Nothing was installed." ;;
    error) die "the signature could not be checked (no temporary folder could be created). Nothing was installed." ;;
    *) if [ "$termux" = 1 ]; then hint="pkg install minisign"; else hint="e.g. sudo apt install minisign / sudo dnf install minisign / sudo pacman -S minisign"; fi
       warn_unverified "$result" "$hint" ;;
esac

if [ -n "$headless" ]; then
    # root (containers, servers): /usr/local/bin is on PATH everywhere; a user: ~/.local/bin
    if [ "$termux" = 1 ]; then dest="$PREFIX/bin"; elif [ "$(id -u)" = 0 ]; then dest=/usr/local/bin; else dest="$HOME/.local/bin"; fi
    mkdir -p "$dest" "$tmp/x"
    tar -xzf "$tmp/$file" -C "$tmp/x"
    [ -f "$tmp/x/nativefs-cli" ] || die "$file holds no nativefs-cli. Nothing was installed."
    [ -e "$dest/nativefs" ] && note "Note: the naTiVeFS app is installed in $dest too; its nativefs-cli is replaced by the headless one."
    install -m 755 "$tmp/x/nativefs-cli" "$dest/"
    ln -sf nativefs-cli "$dest/nativefscli"
    ln -sf nativefs-cli "$dest/nativecli"
    version=$("$dest/nativefs-cli" --version 2>/dev/null | head -n 1) || version=""
    step "Installed" "$dest/nativefs-cli" "naTiVeFS-cli $tag is installed in $dest (${version:-version unknown})."
    case ":$PATH:" in
        *":$dest:"*) ;;
        *) note "$dest is not on your PATH: run it as $dest/nativecli, or: export PATH=\"$dest:\$PATH\"" ;;
    esac
    next_steps
    exit 0
fi

root=""
if [ "$(id -u)" != 0 ] && [ "$family" != other ]; then
    need sudo
    root=sudo
fi
if [ "$family" != other ] && [ "$fancy" = 1 ]; then
    note "Your package manager takes over${root:+ (it may ask for your password)}"
    echo
fi
case "$family" in
    arch) $root pacman -U --noconfirm "$tmp/$file" ;;
    debian) $root apt-get install -y "$tmp/$file" ;;
    fedora) $root dnf install -y "$tmp/$file" ;;
    # our packages are signed with minisign, not with an RPM key
    suse) $root zypper --non-interactive install --allow-unsigned-rpm "$tmp/$file" ;;
    *)
        mkdir -p "$HOME/.local/bin"
        mkdir -p "$tmp/x"
        tar -xzf "$tmp/$file" -C "$tmp/x"
        install -m 755 "$tmp/x/nativefs" "$tmp/x/nativefs-link" "$HOME/.local/bin/"
        # the command line client ships from the release after 1.0.0 on
        if [ -f "$tmp/x/nativefs-cli" ]; then
            install -m 755 "$tmp/x/nativefs-cli" "$HOME/.local/bin/"
            ln -sf nativefs-cli "$HOME/.local/bin/nativefscli"
            ln -sf nativefs-cli "$HOME/.local/bin/nativecli"
        fi
        case ":$PATH:" in
            *":$HOME/.local/bin:"*) ;;
            *) note "Add ~/.local/bin to your PATH to start it by name." ;;
        esac
        ;;
esac

[ "$fancy" = 1 ] && [ "$family" != other ] && echo
step "naTiVeFS $tag is installed" "start it from your app menu or with: nativefs" "naTiVeFS $tag is installed. Start it from your app menu or with: nativefs"
if [ "$family" != other ] && [ -e "$HOME/.local/bin/nativefs" ]; then
    note "An older copy in ~/.local/bin would start instead of this one. Run it with --cleanup and delete it."
fi
command -v ffmpeg >/dev/null 2>&1 || note "Without ffmpeg the camera and voice notes will not work."
{ ldconfig -p || /sbin/ldconfig -p; } 2>/dev/null | grep -q 'libmpv\.so' || note "Without libmpv (mpv) the video player will not work."
