#!/usr/bin/env bash
# Build the fixture "upstream" repos that monolit is tested against.
#
#   fixtures/make.sh <target-dir>
#
# Creates <target-dir>/upstream/<name>.git (bare, what monolit clones from) and
# <target-dir>/work/<name> (a checkout used to push further upstream commits).
#
# The four repos model the linkage kinds monolit has to handle:
#   shared-lib  Rust library
#   backend     Rust service; pins shared-lib by git revision, generates openapi.json
#   frontend    TypeScript; commits a copy of openapi.json, calls backend at runtime
#   py-client   Python; second consumer of the same openapi.json
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <target-dir>" >&2
  exit 2
fi

src="$(cd "$(dirname "$0")/repos" && pwd)"
mkdir -p "$1/upstream" "$1/work"
target="$(cd "$1" && pwd)"

# Ignore the caller's git configuration and fix identity and dates, so the
# fixtures come out the same on every machine.
export GIT_CONFIG_GLOBAL=/dev/null
export GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME="Fixture Author"
export GIT_AUTHOR_EMAIL="fixture@example.invalid"
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME"
export GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_AUTHOR_DATE="2026-01-01T00:00:00Z"
export GIT_COMMITTER_DATE="$GIT_AUTHOR_DATE"

upstream_url() {
  echo "file://$target/upstream/$1.git"
}

# Copy fixtures/repos/<name> into a work tree, commit it, and publish it as a bare repo.
make_repo() {
  local name="$1" work="$target/work/$1"
  cp -R "$src/$name" "$work"
  if [ -f "$work/Cargo.toml.in" ]; then
    sed -e "s|@SHARED_LIB_URL@|$(upstream_url shared-lib)|" \
        -e "s|@SHARED_LIB_REV@|$shared_lib_rev|" \
        "$work/Cargo.toml.in" > "$work/Cargo.toml"
    rm "$work/Cargo.toml.in"
  fi
  git -C "$work" init --quiet --initial-branch=main
  git -C "$work" add --all
  git -C "$work" commit --quiet --message "Initial import of $name"
  git clone --quiet --bare "$work" "$target/upstream/$name.git"
  git -C "$work" remote add origin "$(upstream_url "$name")"
  git -C "$work" fetch --quiet origin
  git -C "$work" branch --quiet --set-upstream-to=origin/main main
}

make_repo shared-lib
shared_lib_rev="$(git -C "$target/work/shared-lib" rev-parse HEAD)"
make_repo backend
make_repo frontend
make_repo py-client

echo "$target/upstream"
