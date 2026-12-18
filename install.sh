#!/bin/sh
set -eu

REPO="xiaopaLLL/git-cage"
INSTALL_DIR="${CAGE_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

os="$(uname -s)"
arch="$(uname -m)"

case "$os" in
    Linux)
        case "$arch" in
            x86_64|amd64) target="x86_64-unknown-linux-gnu" ;;
            *) fail "unsupported Linux architecture: $arch" ;;
        esac
        ;;
    Darwin)
        case "$arch" in
            arm64|aarch64) target="aarch64-apple-darwin" ;;
            x86_64) target="x86_64-apple-darwin" ;;
            *) fail "unsupported macOS architecture: $arch" ;;
        esac
        ;;
    *)
        fail "unsupported operating system: $os"
        ;;
esac

archive="cage-${target}.tar.gz"
checksum="${archive}.sha256"

if [ -n "${CAGE_VERSION:-}" ]; then
    version="${CAGE_VERSION#v}"
    base_url="https://github.com/${REPO}/releases/download/v${version}"
else
    base_url="https://github.com/${REPO}/releases/latest/download"
fi

download() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$dest"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO- "$url" > "$dest"
    else
        fail "neither curl nor wget is available to download $url"
    fi
}

tmp_dir="$(mktemp -d)"
cleanup() {
    rm -rf "$tmp_dir"
}
trap cleanup EXIT INT TERM

printf 'Downloading %s...\n' "$archive"
download "${base_url}/${archive}" "${tmp_dir}/${archive}"
download "${base_url}/${checksum}" "${tmp_dir}/${checksum}"

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$tmp_dir" && sha256sum -c "$checksum")
elif command -v shasum >/dev/null 2>&1; then
    (cd "$tmp_dir" && shasum -a 256 -c "$checksum")
else
    fail "neither sha256sum nor shasum is available to verify SHA-256 checksum"
fi

tar -xzf "${tmp_dir}/${archive}" -C "$tmp_dir" cage
[ -f "${tmp_dir}/cage" ] || fail "archive did not contain cage binary"

mkdir -p "$INSTALL_DIR"
staged="${INSTALL_DIR}/cage.tmp.$$"
cp "${tmp_dir}/cage" "$staged"
chmod 755 "$staged"
mv -f "$staged" "${INSTALL_DIR}/cage"

printf 'Installed cage to %s/cage\n' "$INSTALL_DIR"

case ":${PATH:-}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        printf '\nWarning: %s is not on your PATH. Add it with:\n' "$INSTALL_DIR" >&2
        printf '  export PATH="%s:$PATH"\n\n' "$INSTALL_DIR" >&2
        ;;
esac

printf "Next step: run 'cage doctor' to check installed tools and sandbox support.\n"
