#!/bin/sh
set -eu

repo="xiaopaLLL/git-cage"
install_dir="${CAGE_INSTALL_DIR:-$HOME/.local/bin}"
channel="${CAGE_CHANNEL:-release}"
version="${CAGE_VERSION:-}"
version="${version#v}"

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

download() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO- "$1" > "$2"
    else
        fail "Release installation requires curl or wget"
    fi
}

fetch_release() {
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64|Linux-amd64)
            case "${CAGE_LIBC:-gnu}" in
                gnu|musl) target="x86_64-unknown-linux-${CAGE_LIBC:-gnu}" ;;
                *) fail "CAGE_LIBC must be gnu or musl" ;;
            esac
            ;;
        Darwin-arm64|Darwin-aarch64) target=aarch64-apple-darwin ;;
        Darwin-x86_64|Darwin-amd64) target=x86_64-apple-darwin ;;
        *) fail "No release binary for this platform. Try CAGE_CHANNEL=main" ;;
    esac
    archive="cage-$target.tar.gz"
    base="https://github.com/$repo/releases/latest/download"
    if [ -n "${CAGE_VERSION:-}" ]; then
        valid_version "$version" || fail "Expected CAGE_VERSION=vX.Y.Z or X.Y.Z"
        base="https://github.com/$repo/releases/download/v$version"
    fi
    printf 'Downloading %s from %s\n' "$archive" "$base"
    download "$base/$archive" "$tmp_dir/$archive"
    download "$base/$archive.sha256" "$tmp_dir/checksum"
    expected=$(awk 'NR == 1 {print $1}' "$tmp_dir/checksum")
    if command -v sha256sum >/dev/null 2>&1; then
        digest=$(sha256sum < "$tmp_dir/$archive")
    elif command -v shasum >/dev/null 2>&1; then
        digest=$(shasum -a 256 < "$tmp_dir/$archive")
    else
        fail "No SHA-256 tool found"
    fi
    [ "${#expected}" = 64 ] && [ "$expected" = "${digest%% *}" ] || fail "SHA-256 checksum mismatch"
    tar -xzf "$tmp_dir/$archive" -C "$tmp_dir" cage
    [ -f "$tmp_dir/cage" ] && [ ! -L "$tmp_dir/cage" ] || fail "Missing regular cage binary"
    chmod 755 "$tmp_dir/cage"
    candidate="$tmp_dir/cage"
}

valid_version() {
    case "$1" in *[!0-9.]*) return 1 ;; esac
    printf '%s\n' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'
}

read_version() {
    output=$("$1" --version </dev/null) || return 1
    case "$output" in
        "cage "*) number=${output#cage } ;;
        *) return 1 ;;
    esac
    valid_version "$number" || return 1
    printf '%s\n' "$number"
}

check_existing() {
    [ -f "$1" ] || return 0
    if ! previous=$(read_version "$1"); then
        printf 'Warning: cannot identify the version at %s\n' "$1" >&2
        return 0
    fi
    if awk -v old="$previous" -v new="$incoming" 'BEGIN {
        split(old, a, "[.]"); split(new, b, "[.]")
        for (i = 1; i <= 3; i++)
            if (a[i]+0 != b[i]+0) exit !(a[i]+0 > b[i]+0)
        exit 1
    }'; then
        printf 'Warning: downgrade from %s (%s) to %s\n' "$previous" "$1" "$incoming" >&2
        [ "${CAGE_ALLOW_DOWNGRADE:-}" = 1 ] || fail "Use CAGE_CHANNEL=main or set CAGE_ALLOW_DOWNGRADE=1 to allow this downgrade"
    fi
}

cleanup() {
    if [ -n "$staged" ]; then rm -f "$staged"; fi
    rm -rf "$tmp_dir"
}

main() {
    staged=
    tmp_dir=$(mktemp -d)
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    case "$channel" in
        release) fetch_release ;;
        main)
            [ -z "${CAGE_VERSION:-}" ] || fail "CAGE_VERSION cannot be combined with CAGE_CHANNEL=main"
            command -v cargo >/dev/null 2>&1 || fail "CAGE_CHANNEL=main requires Cargo and Rust 1.89+"
            printf 'Building git-cage from main with Cargo...\n'
            cargo install --git "https://github.com/$repo" --branch main --locked \
                --root "$tmp_dir/build" --bin cage git-cage </dev/null
            candidate="$tmp_dir/build/bin/cage"
            ;;
        *) fail "CAGE_CHANNEL must be release or main" ;;
    esac
    if ! incoming=$(read_version "$candidate" 2>"$tmp_dir/startup") ||
        grep -Eq 'GLIBC_[0-9.]+.*not found' "$tmp_dir/startup"; then
        cat "$tmp_dir/startup" >&2
        fail "Cannot run the candidate cleanly. Check platform compatibility or build locally with CAGE_CHANNEL=main"
    fi
    [ -z "$version" ] || [ "$incoming" = "$version" ] || fail "Expected $version, got $incoming"

    case "$install_dir" in /*) ;; *) install_dir="$PWD/$install_dir" ;; esac
    dest="$install_dir/cage"
    [ ! -d "$dest" ] || fail "$dest is a directory"
    active=$(command -v cage || true)
    check_existing "$dest"
    if [ -n "$active" ] && [ "$active" != "$dest" ]; then check_existing "$active"; fi
    mkdir -p "$install_dir"
    staged=$(mktemp "$install_dir/.cage.XXXXXXXX")
    cp "$candidate" "$staged"
    chmod 755 "$staged"
    mv -f "$staged" "$dest"
    staged=
    hash -r 2>/dev/null || true
    active=$(command -v cage || true)
    printf 'Installed cage %s at %s\n' "$incoming" "$dest"
    if [ -z "$active" ]; then
        printf 'Warning: %s is not on PATH. Add %s to PATH.\n' "$dest" "$install_dir" >&2
    else
        printf 'Active cage %s at %s\n' "$(read_version "$active" || printf unknown)" "$active"
        if [ ! "$active" -ef "$dest" ]; then
            printf 'Warning: another cage has higher PATH priority. Put %s first or choose CAGE_INSTALL_DIR.\n' "$install_dir" >&2
        fi
    fi
    printf "Next step: run 'cage doctor' to check installed tools and sandbox support.\n"
}

main
