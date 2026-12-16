#!/bin/sh
# Build one release binary inside an image build, reusing what the last image
# build left in `target/` (a BuildKit cache mount).
#
#   deploy/build-release.sh <package> <where to leave the binary>
#
# Run from the workspace root. `target/` may be empty: then it is an ordinary
# build from nothing.
#
# cargo decides what to rebuild by file date, and dates lie here: going back to
# an earlier version of a file can bring its old date with it, and cargo would
# keep the newer code. So the dates are set from the CONTENT, against the list
# the last successful build left: what did not change gets one fixed old date,
# what changed gets today's.
set -eu

package=$1
out=$2
target=${CARGO_TARGET_DIR:-target}
list=$target/.sources
now=$(mktemp)
changed=$(mktemp)

mkdir -p "$target"
# Every version a library ever had stays in there. Past this size, start over.
if [ "$(du -sm "$target" | cut -f1)" -gt "${TARGET_MAX_MB:-12000}" ]; then
  echo "build-release: $target is over the limit, starting from nothing"
  find "$target" -mindepth 1 -delete
fi
find crates prompts Cargo.toml -type f ! -path '*/target/*' -exec sha256sum {} + | LC_ALL=C sort > "$now"
find crates prompts Cargo.toml -type f ! -path '*/target/*' -exec touch -d '2000-01-01' {} +
if [ -f "$list" ]; then
  LC_ALL=C comm -13 "$list" "$now" | cut -c67- > "$changed"
else
  cut -c67- "$now" > "$changed"
fi
# The list goes away until this build succeeds. A failed one leaves some crates
# newer than the list says, and the next build must not trust either.
rm -f "$list"
tr '\n' '\0' < "$changed" | xargs -0 -r touch
echo "build-release: $(wc -l < "$changed") of $(wc -l < "$now") files changed since the last build"

# One crate at a time while the third-party ones have to be built: several at
# once run a small machine out of memory. With those in place only ours are
# left, and they come almost one after another anyway.
# What decides whether they are in place: their versions and features, the
# compiler and the build profile.
deps=$( (cat Cargo.lock Cargo.toml crates/*/Cargo.toml; rustc -vV; env | grep '^CARGO_PROFILE_' | LC_ALL=C sort) \
  | sha256sum | cut -c1-64)
if [ "$(cat "$target/.deps" 2>/dev/null || true)" = "$deps" ]; then
  jobs=${BUILD_JOBS_CACHED:-4}
else
  jobs=${BUILD_JOBS:-1}
fi
echo "build-release: cargo build --release -p $package -j $jobs"
cargo build --release -p "$package" -j "$jobs"

cp "$target/release/$package" "$out"
printf '%s' "$deps" > "$target/.deps"
mv "$now" "$list"
