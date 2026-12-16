#!/bin/sh
# Tests deploy/build-release.sh on a toy workspace: what matters is that the
# binary always matches the sources, whatever their dates say.
#   sh deploy/test-build-release.sh
set -eu
script=$(cd "$(dirname "$0")" && pwd)/build-release.sh
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
unset CARGO_TARGET_DIR RUSTC_WRAPPER || true
mkdir -p crates/app/src crates/lib/src prompts
printf '[workspace]\nmembers = ["crates/app", "crates/lib"]\nresolver = "2"\n' > Cargo.toml
printf '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\nlib = { path = "../lib" }\n' > crates/app/Cargo.toml
printf '[package]\nname = "lib"\nversion = "0.1.0"\nedition = "2021"\n' > crates/lib/Cargo.toml
echo 'fn main() { println!("{} {}", lib::word(), include_str!("../../../prompts/p.txt").trim()); }' > crates/app/src/main.rs
word() { echo "pub fn word() -> &'static str { \"$1\" }" > crates/lib/src/lib.rs; }
old() { touch -d '2001-01-01' crates/lib/src/lib.rs prompts/p.txt; }
build() { sh "$script" app "$dir/out" > log 2>&1; }
check() { # what, expected output, expected jobs
  got=$(./out)
  [ "$got" = "$2" ] || { echo "FAIL $1: '$got' is not '$2'"; cat log; exit 1; }
  grep -q -- "-j $3\$" log || { echo "FAIL $1: not -j $3"; cat log; exit 1; }
  echo "ok   $1"
}

word one; echo uno > prompts/p.txt; cargo generate-lockfile -q --offline
build; check "from nothing" "one uno" 1
build; check "nothing changed" "one uno" 4
! grep -q Compiling log || { echo "FAIL: it compiled with nothing changed"; exit 1; }
word two; build; check "a change" "two uno" 4
word one; old; build; check "back to an older version with its old date" "one uno" 4
echo dos > prompts/p.txt; old; build; check "an included text with an old date" "one dos" 4

# The library gets built with the new text and the build fails later.
word three; cp crates/app/src/main.rs main.ok; echo 'broken' > crates/app/src/main.rs
if build; then echo "FAIL: a broken build passed"; exit 1; fi
cp main.ok crates/app/src/main.rs; word one; old; touch -d '2001-01-01' crates/app/src/main.rs
build; check "back after a failed build" "one dos" 4

printf '[features]\nx = []\n' >> crates/lib/Cargo.toml
build; check "other dependencies or features go one at a time" "one dos" 1
TARGET_MAX_MB=0 build; check "over the size limit starts over" "one dos" 1
echo "all good"
