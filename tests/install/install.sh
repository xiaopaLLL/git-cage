#!/bin/sh
set -eu
installer=$1
export CAGE_INSTALL_DIR="$PWD/with spaces" FIXTURE="$PWD"
export PATH="$PWD/tools:$CAGE_INSTALL_DIR:/usr/bin:/bin"
mkdir package
cp tools/cargo package/cage
tar czf release.tar.gz -C package cage
if command -v sha256sum >/dev/null; then
    sha256sum release.tar.gz > release.sha256
else
    shasum -a 256 release.tar.gz > release.sha256
fi
cat > tools/curl <<'EOF'
#!/bin/sh
set -eu
printf '%s\n' "$2" >> "$FIXTURE/urls"
case "$2" in
    *.sha256) cp "$FIXTURE/release.sha256" "$4" ;;
    *.tar.gz) cp "$FIXTURE/release.tar.gz" "$4" ;;
    *) exit 1 ;;
esac
EOF
chmod +x tools/curl
run() { sh "$installer" >result 2>&1 || { cat result; exit 1; }; }
reject() {
    if sh "$installer" >result 2>&1; then cat result; exit 1; fi
    grep -qi "$1" result || { cat result; exit 1; }
}

run
grep -q '/releases/latest/download/' urls
test "$(cage --version)" = 'cage 0.2.0'
TEST_GLIBC_WARNING=1 reject 'platform compatibility'
CAGE_VERSION=v0.2.0 run
grep -q '/releases/download/v0.2.0/' urls
if [ "$(uname -s)" = Linux ]; then
    CAGE_LIBC=musl run
    grep -q 'cage-x86_64-unknown-linux-musl.tar.gz' urls
    CAGE_LIBC=bad reject 'CAGE_LIBC'
fi
CAGE_VERSION=v0.3.1 reject 'Expected'
CAGE_CHANNEL=main CAGE_VERSION=0.2.0 reject 'cannot be combined'
CAGE_CHANNEL=main run
test "$(cage --version)" = "$TEST_VERSION"
reject 'CAGE_ALLOW_DOWNGRADE'
test "$(cage --version)" = "$TEST_VERSION"
mv "$CAGE_INSTALL_DIR/cage" tools/cage
ln -s "$PWD/tools/cage" "$CAGE_INSTALL_DIR/cage"
reject 'CAGE_ALLOW_DOWNGRADE'
test -L "$CAGE_INSTALL_DIR/cage"
CAGE_ALLOW_DOWNGRADE=1 run
grep -q 'higher PATH priority' result
reject 'CAGE_ALLOW_DOWNGRADE'
test "$("$CAGE_INSTALL_DIR/cage" --version)" = 'cage 0.2.0'
test "$(tools/cage --version)" = "$TEST_VERSION"
echo invalid > release.sha256
reject 'checksum mismatch'
test "$("$CAGE_INSTALL_DIR/cage" --version)" = 'cage 0.2.0'
