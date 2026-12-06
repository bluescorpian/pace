#!/bin/sh
# Installs pace from its GitHub release on Linux or macOS: picks the archive
# for this OS and CPU (docs/install.md), checks it against its .sha256 and
# puts the binary in a directory you own. It needs no root and edits no
# shell startup file.
#
#   curl -fsSL https://raw.githubusercontent.com/bluescorpian/pace/main/install.sh | sh
#
# Environment:
#   PACE_VERSION      the release to install, as 0.1.0 or v0.1.0; default
#                     the latest. Once installed, pace must report it.
#   PACE_INSTALL_DIR  where the binary goes; default ~/.local/bin.
#   PACE_BASE_URL     the directory holding the archives, for a mirror or a
#                     local copy (file:// works with curl); default the
#                     release's download URL. The release workflow sets it
#                     to the archives it has just built.
#
# Everything is inside main, run on the last line, so a download cut short
# runs nothing.
set -eu

repo=https://github.com/bluescorpian/pace

say() { printf 'pace-install: %s\n' "$*"; }
die() {
    say "$*" >&2
    exit 1
}

# The release target for this machine, from docs/install.md's table.
target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$arch" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "no release for CPU $arch; install from source (https://github.com/bluescorpian/pace/blob/main/docs/install.md)" ;;
    esac
    case "$os" in
    Linux) echo "$arch-unknown-linux-musl" ;;
    Darwin)
        # A shell under Rosetta reports x86_64 on Apple silicon.
        if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
            arch=aarch64
        fi
        echo "$arch-apple-darwin"
        ;;
    MINGW* | MSYS* | CYGWIN*)
        die "on Windows, run install.ps1 in PowerShell instead (https://github.com/bluescorpian/pace/blob/main/docs/install.md)"
        ;;
    *) die "no release for $os; install from source (https://github.com/bluescorpian/pace/blob/main/docs/install.md)" ;;
    esac
}

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        die "needs curl or wget"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        die "needs sha256sum or shasum to check the download"
    fi
}

main() {
    archive="pace-$(target).tar.gz"
    version=${PACE_VERSION:-}
    version=${version#v}
    if [ -n "${PACE_BASE_URL:-}" ]; then
        base=${PACE_BASE_URL%/}
    elif [ -n "$version" ]; then
        base="$repo/releases/download/v$version"
    else
        base="$repo/releases/latest/download"
    fi
    dir=${PACE_INSTALL_DIR:-$HOME/.local/bin}
    # Without trailing slashes, as PATH entries are matched below.
    while [ "$dir" != / ] && [ "${dir%/}" != "$dir" ]; do dir=${dir%/}; done

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    say "downloading $base/$archive"
    fetch "$base/$archive" "$tmp/$archive" ||
        die "download of $archive failed; other routes: https://github.com/bluescorpian/pace/blob/main/docs/install.md"
    fetch "$base/$archive.sha256" "$tmp/$archive.sha256" || die "download of $archive.sha256 failed"
    want=$(cut -d ' ' -f 1 <"$tmp/$archive.sha256")
    got=$(sha256 "$tmp/$archive")
    [ "$got" = "$want" ] || die "checksum mismatch for $archive: got $got, want $want"

    (cd "$tmp" && tar xzf "$archive" pace)
    mkdir -p "$dir"
    # Copied beside the old binary, then renamed over it, so a pace that is
    # running keeps its file and a failed copy leaves the old one in place.
    cp "$tmp/pace" "$dir/.pace.new"
    chmod 755 "$dir/.pace.new"
    mv -f "$dir/.pace.new" "$dir/pace"

    installed=$("$dir/pace" --version) || die "$dir/pace does not run"
    if [ -n "$version" ] && [ "$installed" != "pace $version" ]; then
        die "$dir/pace reports '$installed', not pace $version"
    fi
    say "installed $installed at $dir/pace"

    case ":$PATH:" in
    *":$dir:"*)
        first=$(command -v pace || true)
        if [ "$first" != "$dir/pace" ]; then
            say "warning: $first comes before $dir on PATH"
        fi
        ;;
    *) say "warning: $dir is not on PATH; add it in your shell's startup file" ;;
    esac
    say "next: run 'pace setup' to wire your coding agents to it"
}

main "$@"
