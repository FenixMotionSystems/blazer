#!/usr/bin/env bash
# Exercises install.sh against a fake release server on 127.0.0.1.
#
# Nothing here touches GitHub or the real network: the metadata, the binary and
# its SHA256SUMS are files this script writes into a temporary folder, and
# scripts/tests/fake-release-server.py serves them exactly where install.sh
# expects them. The cases that matter are the happy path and the three ways an
# install must be refused (wrong hash, no hash, no binary).
#
# Run: bash scripts/tests/install-sh.test.sh

set -u

here="$(cd "$(dirname "$0")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
installer="$repo_root/install.sh"

work="$(mktemp -d "${TMPDIR:-/tmp}/blazer-install-test.XXXXXX")"
release="$work/release"
bin="$work/bin"
mkdir -p "$release" "$bin"

server=""
cleanup() {
    [ -n "$server" ] && kill "$server" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

if ! command -v python3 >/dev/null 2>&1; then
    echo "SKIP: python3 is needed to serve the fake release"
    exit 0
fi

failed=0
ok() { printf '  ok   %s\n' "$1"; }
not_ok() { printf '  FAIL %s\n' "$1"; failed=1; }

# ---- a release that looks real --------------------------------------------

# Bigger than the 1 KiB floor install.sh (and blazer update) refuse to install.
head -c 4096 /dev/urandom > "$release/blazer-linux-x86_64" 2>/dev/null \
    || dd if=/dev/urandom of="$release/blazer-linux-x86_64" bs=4096 count=1 2>/dev/null
head -c 4096 /dev/urandom > "$release/blazer-linux-aarch64" 2>/dev/null \
    || dd if=/dev/urandom of="$release/blazer-linux-aarch64" bs=4096 count=1 2>/dev/null

write_checksums() {
    ( cd "$release" && sha256sum blazer-linux-x86_64 blazer-linux-aarch64 > SHA256SUMS )
}
write_checksums

python3 "$here/fake-release-server.py" --root "$release" --tag v0.9.9 --port-file "$work/port" \
    >"$work/server.log" 2>&1 &
server=$!

for _ in $(seq 1 200); do
    [ -s "$work/port" ] && break
    sleep 0.05
done
if [ ! -s "$work/port" ]; then
    echo "no pude arrancar el servidor falso; mira $work/server.log"
    cat "$work/server.log"
    exit 1
fi
port="$(cat "$work/port")"

run_installer() { # install-dir [extra env...]
    dir="$1"
    shift
    env -i \
        HOME="$work/home" \
        PATH="/usr/local/bin:/usr/bin:/bin" \
        BLAZER_API_BASE="http://127.0.0.1:$port" \
        BLAZER_RELEASE_BASE="http://127.0.0.1:$port/download" \
        BLAZER_INSTALL_DIR="$dir" \
        "$@" \
        sh "$installer" >"$work/out" 2>"$work/err"
}

echo "install.sh against a fake release server"

# ---- the happy path -------------------------------------------------------

if run_installer "$bin"; then ok "instala y sale con 0"; else not_ok "instala (salió $?): $(cat "$work/err")"; fi
if [ -x "$bin/blazer" ]; then ok "deja el binario ejecutable"; else not_ok "deja el binario ejecutable"; fi
if cmp -s "$bin/blazer" "$release/blazer-linux-x86_64"; then
    ok "lo instalado son los bytes de la release"
else
    not_ok "lo instalado son los bytes de la release"
fi
if grep -q 'Installed:' "$work/out"; then ok "dice dónde lo dejó"; else not_ok "dice dónde lo dejó"; fi

# Not on PATH: it has to say so, because typing `blazer` will not work.
if grep -q 'not in your PATH' "$work/err"; then
    ok "avisa de que la carpeta no está en PATH"
else
    not_ok "avisa de que la carpeta no está en PATH"
fi

# On PATH: it must not nag.
bin2="$work/bin2"
mkdir -p "$bin2"
if env -i HOME="$work/home" PATH="$bin2:/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port/download" \
    BLAZER_INSTALL_DIR="$bin2" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    if grep -q 'not in your PATH' "$work/err"; then
        not_ok "no avisa cuando la carpeta ya está en PATH"
    else
        ok "no avisa cuando la carpeta ya está en PATH"
    fi
else
    not_ok "instala con la carpeta ya en PATH: $(cat "$work/err")"
fi

# ---- a hash that does not match ------------------------------------------

wrong="$work/wrong"
mkdir -p "$wrong"
printf '%064d  blazer-linux-x86_64\n' 0 > "$wrong/SHA256SUMS"
cp "$release/blazer-linux-x86_64" "$wrong/blazer-linux-x86_64"

kill "$server" 2>/dev/null
python3 "$here/fake-release-server.py" --root "$wrong" --tag v0.9.9 --port-file "$work/port2" \
    >"$work/server2.log" 2>&1 &
server=$!
for _ in $(seq 1 200); do
    [ -s "$work/port2" ] && break
    sleep 0.05
done
port2="$(cat "$work/port2")"

rm -rf "$bin/keep"
if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port2" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port2/download" \
    BLAZER_INSTALL_DIR="$bin/keep" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    not_ok "un sha256 que no coincide no instala"
else
    ok "un sha256 que no coincide no instala"
fi
if [ -e "$bin/keep/blazer" ]; then
    not_ok "no deja nada en disco cuando el sha256 falla"
else
    ok "no deja nada en disco cuando el sha256 falla"
fi
if grep -q 'sha256 mismatch' "$work/err"; then
    ok "dice que el sha256 no coincide"
else
    not_ok "dice que el sha256 no coincide: $(cat "$work/err")"
fi

# ---- a release with no manifest ------------------------------------------

no_manifest="$work/no-manifest"
mkdir -p "$no_manifest"
cp "$release/blazer-linux-x86_64" "$no_manifest/blazer-linux-x86_64"

kill "$server" 2>/dev/null
python3 "$here/fake-release-server.py" --root "$no_manifest" --tag v0.9.9 --port-file "$work/port3" \
    >"$work/server3.log" 2>&1 &
server=$!
for _ in $(seq 1 200); do
    [ -s "$work/port3" ] && break
    sleep 0.05
done
port3="$(cat "$work/port3")"

if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port3" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port3/download" \
    BLAZER_INSTALL_DIR="$work/nomanifest-bin" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    not_ok "no instala sin SHA256SUMS"
else
    ok "no instala sin SHA256SUMS"
fi
if grep -q 'SHA256SUMS' "$work/err"; then
    ok "explica que falta SHA256SUMS"
else
    not_ok "explica que falta SHA256SUMS: $(cat "$work/err")"
fi

# ---- a release with no binary for this machine ---------------------------

no_binary="$work/no-binary"
mkdir -p "$no_binary"
( cd "$no_binary" && printf 'x' > SHA256SUMS )

kill "$server" 2>/dev/null
python3 "$here/fake-release-server.py" --root "$no_binary" --tag v0.9.9 --port-file "$work/port4" \
    >"$work/server4.log" 2>&1 &
server=$!
for _ in $(seq 1 200); do
    [ -s "$work/port4" ] && break
    sleep 0.05
done
port4="$(cat "$work/port4")"

if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port4" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port4/download" \
    BLAZER_INSTALL_DIR="$work/nobinary-bin" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    not_ok "falla claro cuando la release no trae binario para esta máquina"
else
    ok "falla claro cuando la release no trae binario para esta máquina"
fi
if grep -q 'has no blazer-linux' "$work/err"; then
    ok "dice qué binario faltaba"
else
    not_ok "dice qué binario faltaba: $(cat "$work/err")"
fi

# ---- a version the release server does not have --------------------------

if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port4" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port4/download" \
    BLAZER_INSTALL_DIR="$work/version-bin" \
    BLAZER_VERSION="v9.9.9" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    not_ok "una versión que no existe no instala nada"
else
    ok "una versión que no existe no instala nada"
fi
if grep -q 'could not read the releases' "$work/err"; then
    ok "BLAZER_VERSION lee la release de ese tag y no de la última"
else
    not_ok "BLAZER_VERSION lee la release de ese tag: $(cat "$work/err")"
fi

# ---- a private repository -----------------------------------------------

private="$work/private"
mkdir -p "$private"
cp "$release/blazer-linux-x86_64" "$private/blazer-linux-x86_64"
( cd "$private" && sha256sum blazer-linux-x86_64 > SHA256SUMS )

kill "$server" 2>/dev/null
python3 "$here/fake-release-server.py" --root "$private" --tag v0.9.9 \
    --require-token test-token --port-file "$work/port5" >"$work/server5.log" 2>&1 &
server=$!
for _ in $(seq 1 200); do
    [ -s "$work/port5" ] && break
    sleep 0.05
done
port5="$(cat "$work/port5")"

# Without a token GitHub answers 404, which is exactly what this server does.
if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port5" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port5/download" \
    BLAZER_INSTALL_DIR="$work/private-bin" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    not_ok "sin token no ve la release de un repositorio privado"
else
    ok "sin token no ve la release de un repositorio privado"
fi

if env -i HOME="$work/home" PATH="/usr/local/bin:/usr/bin:/bin" \
    BLAZER_API_BASE="http://127.0.0.1:$port5" \
    BLAZER_RELEASE_BASE="http://127.0.0.1:$port5/download" \
    BLAZER_INSTALL_DIR="$work/private-bin" \
    BLAZER_GITHUB_TOKEN="test-token" \
    sh "$installer" >"$work/out" 2>"$work/err"; then
    ok "con BLAZER_GITHUB_TOKEN instala desde un repositorio privado"
else
    not_ok "con BLAZER_GITHUB_TOKEN instala: $(cat "$work/err")"
fi

# ---- only a beta published ------------------------------------------------

kill "$server" 2>/dev/null
python3 "$here/fake-release-server.py" --root "$release" --tag v0.9.9-beta.2 \
    --port-file "$work/port6" >"$work/server6.log" 2>&1 &
server=$!
for _ in $(seq 1 200); do
    [ -s "$work/port6" ] && break
    sleep 0.05
done
port="$(cat "$work/port6")"

if run_installer "$work/beta-bin" && cmp -s "$work/beta-bin/blazer" "$release/blazer-linux-x86_64"; then
    ok "sin versión terminada instala la beta más nueva"
else
    not_ok "sin versión terminada instala la beta: $(cat "$work/err")"
fi
if grep -q 'newest beta' "$work/out" && grep -q 'v0.9.9-beta.2' "$work/out"; then
    ok "y dice que es una beta, y cuál"
else
    not_ok "y dice que es una beta: $(cat "$work/out")"
fi

echo
if [ "$failed" -ne 0 ]; then
    echo "install.sh: hay casos en rojo"
    exit 1
fi
echo "install.sh: todo en verde"
