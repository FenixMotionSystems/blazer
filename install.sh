#!/bin/sh
# Blazer installer for Linux and macOS.
#
#   sh install.sh
#
# Downloads the newest published release, checks it against the SHA256SUMS the
# release ships, and puts the binary in ~/.local/bin. No sudo, no package
# manager, nothing written outside that folder and a temporary directory.
#
# The asset names below are the same ones `blazer update` asks for
# (crates/blazer-client/src/update.rs) and the same ones the release workflow
# uploads; a test in that file keeps the three lists equal.
#
# Environment (all optional):
#   BLAZER_REPO          owner/name          (default FenixMotionSystems/blazer)
#                        the same name `blazer update` reads; BLAZER_UPDATE_REPO
#                        is the name it used to read and still works
#   BLAZER_VERSION       tag, e.g. v0.1.0    (default: the latest release,
#                        or the newest beta while there is no other)
#   BLAZER_INSTALL_DIR   where the binary goes (default $HOME/.local/bin)
#   BLAZER_API_BASE      release metadata base (default https://api.github.com)
#   BLAZER_RELEASE_BASE  asset base (default https://github.com/<repo>/releases/download)
#   BLAZER_GITHUB_TOKEN  only for a private repository: GitHub answers 404 to
#                        everything else, which looks like "no release yet"
# The two URL bases exist so a mirror — and the test suite, against a local
# server — can point somewhere else without editing this file.
set -eu

REPO="${BLAZER_REPO:-${BLAZER_UPDATE_REPO:-FenixMotionSystems/blazer}}"
VERSION="${BLAZER_VERSION:-}"
INSTALL_DIR="${BLAZER_INSTALL_DIR:-$HOME/.local/bin}"
API_BASE="${BLAZER_API_BASE:-https://api.github.com}"
RELEASE_BASE="${BLAZER_RELEASE_BASE:-https://github.com/$REPO/releases/download}"
CHECKSUMS="SHA256SUMS"
TOKEN="${BLAZER_GITHUB_TOKEN:-}"

say() { printf '%s\n' "$*"; }
warn() { printf 'install.sh: %s\n' "$*" >&2; }
fail() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

need() { command -v "$1" >/dev/null 2>&1; }

download() { # url destination
    if need curl; then
        if [ -n "$TOKEN" ]; then
            curl -fsSL --retry 3 --connect-timeout 20 -H "Authorization: Bearer $TOKEN" "$1" -o "$2"
        else
            curl -fsSL --retry 3 --connect-timeout 20 "$1" -o "$2"
        fi
    elif need wget; then
        if [ -n "$TOKEN" ]; then
            wget -q -T 20 --header="Authorization: Bearer $TOKEN" -O "$2" "$1"
        else
            wget -q -T 20 -O "$2" "$1"
        fi
    else
        fail "I need curl or wget to download anything."
    fi
}

sha256_of() { # file
    if need sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    elif need shasum; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif need openssl; then
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    else
        fail "I cannot compute a sha256 (no sha256sum, shasum or openssl)."
    fi
}

# ---- which binary is this machine -----------------------------------------

os="$(uname -s)"
arch="$(uname -m)"
case "$os-$arch" in
    Linux-x86_64) asset="blazer-linux-x86_64" ;;
    Linux-aarch64 | Linux-arm64) asset="blazer-linux-aarch64" ;;
    Darwin-x86_64) asset="blazer-darwin-x86_64" ;;
    Darwin-arm64) asset="blazer-darwin-aarch64" ;;
    *)
        fail "there is no Blazer binary for $os $arch yet."
        ;;
esac

# ---- find the release ------------------------------------------------------

if [ -n "$VERSION" ]; then
    api="$API_BASE/repos/$REPO/releases/tags/$VERSION"
    tag="$VERSION"
else
    api="$API_BASE/repos/$REPO/releases/latest"
    tag=""
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/blazer.install.XXXXXX")" || fail "I cannot create a temporary folder."
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

# GitHub leaves betas out of `latest`. While there is no finished version, the
# newest beta is what there is, and it is in the plain list, newest first.
if ! download "$api" "$tmp/release.json" 2>"$tmp/why"; then
    if [ -n "$tag" ] || ! download "$API_BASE/repos/$REPO/releases?per_page=1" "$tmp/release.json" 2>>"$tmp/why" ||
        ! grep -q '"tag_name"' "$tmp/release.json"; then
        cat "$tmp/why" >&2
        fail "I could not read the releases of $REPO at $api.
  Either there is no published release yet, or there is no network."
    fi
    say "There is no finished version yet: installing the newest beta."
fi

if [ -z "$tag" ]; then
    tag="$(tr ',' '\n' < "$tmp/release.json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    [ -n "$tag" ] || fail "the release metadata has no tag_name."
fi

binary_url="$RELEASE_BASE/$tag/$asset"
checksums_url="$RELEASE_BASE/$tag/$CHECKSUMS"
# The URLs are built from the tag instead of read out of the release JSON:
# `github.com/<repo>/releases/download/<tag>/<name>` is GitHub's own stable
# shape, it is the same file `blazer update` gets from `browser_download_url`,
# and it keeps this script from parsing an API response with `sed`.

# ---- download and verify ---------------------------------------------------

if ! download "$binary_url" "$tmp/$asset"; then
    fail "the release $tag has no $asset."
fi

if ! download "$checksums_url" "$tmp/$CHECKSUMS"; then
    fail "the release $tag has no $CHECKSUMS, so I cannot check the binary and I will not install it."
fi

expected="$(awk -v file="$asset" '
    {
        hash = $1
        name = $2
        sub(/^\*/, "", name)
        if (name == file && length(hash) == 64 && hash ~ /^[0-9a-fA-F]+$/) {
            print tolower(hash)
            exit
        }
    }' "$tmp/$CHECKSUMS")"

[ -n "$expected" ] || fail "$asset is not listed in $CHECKSUMS; the release does not vouch for it."

actual="$(sha256_of "$tmp/$asset")"
if [ "$actual" != "$expected" ]; then
    fail "sha256 mismatch for $asset: expected $expected, got $actual. Nothing was installed."
fi

size=$(wc -c < "$tmp/$asset" | tr -d ' ')
say "Blazer $tag ($size bytes, sha256 $(printf '%s' "$expected" | cut -c1-12)…)"

# ---- install ---------------------------------------------------------------

mkdir -p "$INSTALL_DIR" || fail "I cannot create $INSTALL_DIR."

# Staged beside the target and renamed into place: a half-written copy never
# ends up as `blazer`, and a running binary can be replaced on Linux.
staged="$INSTALL_DIR/.blazer.new.$$"
trap 'rm -rf "$tmp"; rm -f "$INSTALL_DIR/.blazer.new.$$"' EXIT HUP INT TERM

cp "$tmp/$asset" "$staged" || fail "I cannot write in $INSTALL_DIR."
chmod 755 "$staged" || fail "I cannot make $staged executable."
if ! mv -f "$staged" "$INSTALL_DIR/blazer"; then
    rm -f "$staged"
    fail "I cannot move the binary to $INSTALL_DIR/blazer."
fi

say "Installed: $INSTALL_DIR/blazer"
say "Check it with: blazer --version"

case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *)
        warn "$INSTALL_DIR is not in your PATH, so typing 'blazer' will not find it yet."
        say "  bash/zsh:  echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.profile && . ~/.profile"
        say "  zsh:       echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.zshrc && . ~/.zshrc"
        say "  fish:      fish_add_path $INSTALL_DIR"
        ;;
esac

say "Update later with: blazer update"
