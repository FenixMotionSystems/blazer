#!/bin/sh
# Blazer installer for Linux and macOS.
#
#   sh install.sh
#
# Downloads the newest published release, checks it against the SHA256SUMS the
# release ships, checks that it starts on this machine, and puts the binary in
# ~/.local/bin. No sudo, no package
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
#   BLAZER_LANG          es or en: the language of the messages (default: the
#                        system's). Blazer itself reads the same name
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

case "${BLAZER_LANG:-${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}}" in
    [eE][sS]*) spanish=1 ;;
    *) spanish="" ;;
esac

# Every message is written twice, in English and in Spanish, side by side.
pick() { if [ -n "$spanish" ]; then printf '%s' "$2"; else printf '%s' "$1"; fi; }
say() { printf '%s\n' "$(pick "$1" "$2")"; }
warn() { printf 'install.sh: %s\n' "$(pick "$1" "$2")" >&2; }
fail() {
    warn "$1" "$2"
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
        fail "I need curl or wget to download anything." "Hace falta curl o wget para descargar."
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
        fail "I cannot compute a sha256 (no sha256sum, shasum or openssl)." \
            "No se puede calcular el sha256 (no hay sha256sum, shasum ni openssl)."
    fi
}

# The package that carries a library, for the package manager of this machine.
package_of() { # library
    case "$manager:$1" in
        # Renamed in Debian 13 and Ubuntu 24.04, the first ones with glibc 2.39.
        apt:libasound.so.2) if glibc_from 2 39; then echo libasound2t64; else echo libasound2; fi ;;
        zypper:libasound.so.2) echo libasound2 ;;
        dnf:libasound.so.2 | pacman:libasound.so.2) echo alsa-lib ;;
        apt:libgbm.so.1 | zypper:libgbm.so.1) echo libgbm1 ;;
        dnf:libgbm.so.1) echo mesa-libgbm ;;
        pacman:libgbm.so.1) echo mesa ;;
        apt:libwayland-client.so.0 | zypper:libwayland-client.so.0) echo libwayland-client0 ;;
        dnf:libwayland-client.so.0) echo libwayland-client ;;
        pacman:libwayland-client.so.0) echo wayland ;;
        apt:libxcb.so.1 | zypper:libxcb.so.1) echo libxcb1 ;;
        dnf:libxcb.so.1 | pacman:libxcb.so.1) echo libxcb ;;
        apt:libgcc_s.so.1) echo libgcc-s1 ;;
        zypper:libgcc_s.so.1) echo libgcc_s1 ;;
        dnf:libgcc_s.so.1) echo libgcc ;;
        pacman:libgcc_s.so.1) echo gcc-libs ;;
    esac
}

glibc_from() { # major minor
    getconf GNU_LIBC_VERSION 2>/dev/null | awk -v major="$1" -v minor="$2" '
        { split($2, v, "."); found = (v[1] + 0 > major || (v[1] + 0 == major && v[2] + 0 >= minor)) }
        END { exit !found }'
}

# Runs the new binary once, before it takes the place of the old one: a program
# that cannot start here must not replace one that did. Without stdin, because
# in `curl ... | sh` stdin is the rest of this script.
check_it_starts() { # file
    limit=""
    if need timeout; then limit="timeout 30"; fi
    # shellcheck disable=SC2086 # two words or none, on purpose
    if LC_ALL=C $limit "$1" --version >/dev/null 2>"$tmp/start" </dev/null; then
        return 0
    fi

    if ldd --version 2>&1 | grep -qi musl; then
        fail "this system uses musl, and the Blazer binary needs glibc. Build it from source: docs/install.md. Nothing was installed." \
            "este sistema usa musl y el programa de Blazer necesita glibc. Hay que compilarlo: docs/install.md. No se ha instalado nada."
    fi
    if grep -q 'GLIBC_' "$tmp/start"; then
        fail "this system is too old for the Blazer binary: it needs glibc 2.35 (Ubuntu 22.04, Debian 12 or newer). Nothing was installed." \
            "este sistema es demasiado antiguo para el programa de Blazer: necesita glibc 2.35 (Ubuntu 22.04, Debian 12 o posterior). No se ha instalado nada."
    fi

    missing="$(LC_ALL=C ldd "$1" 2>/dev/null | awk '/=> not found/ { print $1 }' | sort -u)"
    if [ -n "$missing" ]; then
        manager=""
        if need apt-get; then manager=apt
        elif need dnf; then manager=dnf
        elif need pacman; then manager=pacman
        elif need zypper; then manager=zypper
        fi
        packages=""
        for library in $missing; do
            package="$(package_of "$library")"
            [ -z "$package" ] || packages="$packages $package"
        done
        names="$(printf '%s' "$missing" | tr '\n' ' ')"
        warn "Blazer does not start here: these libraries are missing: $names" \
            "Blazer no arranca en este equipo: faltan estas bibliotecas: $names"
        if [ -n "$packages" ]; then
            case "$manager" in
                apt) order="sudo apt update && sudo apt install$packages" ;;
                dnf) order="sudo dnf install$packages" ;;
                pacman) order="sudo pacman -S$packages" ;;
                zypper) order="sudo zypper install$packages" ;;
            esac
            warn "install them with:  $order" "se instalan con:  $order"
        fi
        fail "then run this again. Nothing was installed." "después, repite la instalación. No se ha instalado nada."
    fi

    cat "$tmp/start" >&2
    fail "the download is right, but Blazer does not start on this machine; the reason is above. Nothing was installed." \
        "la descarga es correcta, pero Blazer no arranca en este equipo; arriba está el motivo. No se ha instalado nada."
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
        fail "there is no Blazer binary for $os $arch yet." "todavía no hay programa de Blazer para $os $arch."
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

tmp="$(mktemp -d "${TMPDIR:-/tmp}/blazer.install.XXXXXX")" || fail "I cannot create a temporary folder." "no se puede crear una carpeta temporal."
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

# GitHub leaves betas out of `latest`. While there is no finished version, the
# newest beta is what there is, and it is in the plain list, newest first.
if ! download "$api" "$tmp/release.json" 2>"$tmp/why"; then
    if [ -n "$tag" ] || ! download "$API_BASE/repos/$REPO/releases?per_page=1" "$tmp/release.json" 2>>"$tmp/why" ||
        ! grep -q '"tag_name"' "$tmp/release.json"; then
        cat "$tmp/why" >&2
        fail "I could not read the releases of $REPO at $api.
  Either there is no published release yet, or there is no network." \
            "no se pueden leer las versiones de $REPO en $api.
  O todavía no hay ninguna publicada, o no hay red."
    fi
    say "There is no finished version yet: installing the newest beta." \
        "Todavía no hay versión terminada: se instala la beta más nueva."
fi

if [ -z "$tag" ]; then
    tag="$(tr ',' '\n' < "$tmp/release.json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    [ -n "$tag" ] || fail "the release metadata has no tag_name." "los datos de la versión no traen tag_name."
fi

binary_url="$RELEASE_BASE/$tag/$asset"
checksums_url="$RELEASE_BASE/$tag/$CHECKSUMS"
# The URLs are built from the tag instead of read out of the release JSON:
# `github.com/<repo>/releases/download/<tag>/<name>` is GitHub's own stable
# shape, it is the same file `blazer update` gets from `browser_download_url`,
# and it keeps this script from parsing an API response with `sed`.

# ---- download and verify ---------------------------------------------------

if ! download "$binary_url" "$tmp/$asset"; then
    fail "the release $tag has no $asset." "la versión $tag no trae $asset."
fi

if ! download "$checksums_url" "$tmp/$CHECKSUMS"; then
    fail "the release $tag has no $CHECKSUMS, so I cannot check the binary and I will not install it." \
        "la versión $tag no trae $CHECKSUMS: no se puede comprobar el programa y no se instala."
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

[ -n "$expected" ] || fail "$asset is not listed in $CHECKSUMS; the release does not vouch for it." \
    "$asset no aparece en $CHECKSUMS: la versión no responde por él."

actual="$(sha256_of "$tmp/$asset")"
if [ "$actual" != "$expected" ]; then
    fail "sha256 mismatch for $asset: expected $expected, got $actual. Nothing was installed." \
        "el sha256 de $asset no coincide: se esperaba $expected y ha salido $actual. No se ha instalado nada."
fi

size=$(wc -c < "$tmp/$asset" | tr -d ' ')
short="$(printf '%s' "$expected" | cut -c1-12)"
say "Blazer $tag ($size bytes, sha256 $short…)" "Blazer $tag ($size bytes, sha256 $short…)"

# ---- install ---------------------------------------------------------------

mkdir -p "$INSTALL_DIR" || fail "I cannot create $INSTALL_DIR." "no se puede crear $INSTALL_DIR."

# Staged beside the target and renamed into place: a half-written copy never
# ends up as `blazer`, and a running binary can be replaced on Linux.
staged="$INSTALL_DIR/.blazer.new.$$"
trap 'rm -rf "$tmp"; rm -f "$INSTALL_DIR/.blazer.new.$$"' EXIT HUP INT TERM

cp "$tmp/$asset" "$staged" || fail "I cannot write in $INSTALL_DIR." "no se puede escribir en $INSTALL_DIR."
chmod 755 "$staged" || fail "I cannot make $staged executable." "no se puede hacer ejecutable $staged."
check_it_starts "$staged"
if ! mv -f "$staged" "$INSTALL_DIR/blazer"; then
    rm -f "$staged"
    fail "I cannot move the binary to $INSTALL_DIR/blazer." "no se puede mover el programa a $INSTALL_DIR/blazer."
fi

say "Installed: $INSTALL_DIR/blazer" "Instalado: $INSTALL_DIR/blazer"

case ":$PATH:" in
    *":$INSTALL_DIR:"*)
        # In PATH, but another folder may come first. Somebody else's file is
        # not deleted: it is named, and the person decides. The same bytes are
        # the same program, a link to it for example.
        other="$(command -v blazer 2>/dev/null || true)"
        if [ -n "$other" ] && [ "$other" != "$INSTALL_DIR/blazer" ] && ! cmp -s "$other" "$INSTALL_DIR/blazer"; then
            warn "there is another Blazer before this one in your PATH, and typing 'blazer' opens that one: $other" \
                "hay otro Blazer antes que este en el PATH, y al escribir «blazer» se abre ese: $other"
            say "If you do not need it, delete that file. Meanwhile, this one opens with: $INSTALL_DIR/blazer" \
                "Si no hace falta, borra ese fichero. Mientras tanto, este se abre con: $INSTALL_DIR/blazer"
        fi
        ;;
    *)
        warn "$INSTALL_DIR is not in your PATH, so typing 'blazer' will not find it yet. Run the line for your shell:" \
            "$INSTALL_DIR no está en el PATH, así que todavía no basta con escribir «blazer». Ejecuta la línea de tu terminal:"
        printf '%s\n' "  bash:      echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.profile && . ~/.profile"
        printf '%s\n' "  zsh:       echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.zshrc && . ~/.zshrc"
        printf '%s\n' "  fish:      fish_add_path $INSTALL_DIR"
        ;;
esac

say "Update later with: blazer update" "Para actualizarlo más adelante: blazer update"
