#!/usr/bin/env bash
# Build the stand-in workspace for bench/tasks-tokio-stack.toml: ten related
# Rust repos, once as a plain directory of clones and once with monolit.
#
#   bench/setup-tokio-stack.sh <target-dir>
#
# Creates <target-dir>/w1/workspace (plain) and <target-dir>/w2/workspace
# (monolit). The two live under separate, neutrally named parents so that a
# session in one cannot stumble on the other.
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <target-dir>" >&2
  exit 2
fi
mkdir -p "$1/w1/workspace" "$1/w2"
target="$(cd "$1" && pwd)"

repos=(
  tokio-rs/tokio hyperium/hyper tower-rs/tower tokio-rs/axum tokio-rs/tracing
  tokio-rs/bytes hyperium/http tower-rs/tower-http tokio-rs/mio hyperium/hyper-util
)
for repo in "${repos[@]}"; do
  git -C "$target/w1/workspace" clone --quiet --depth 1 "https://github.com/$repo.git" &
done
wait

# The same commits in both, so the only difference is what monolit adds.
cp -R "$target/w1/workspace" "$target/w2/workspace"
cd "$target/w2/workspace"
monolit init
monolit sync
# Commit the workspace files, as a real workspace would, so the session starts clean.
git add --all
git -c user.name=bench -c user.email=bench@example.invalid commit --quiet --message "Workspace files"

echo "plain:  $target/w1/workspace"
echo "mapped: $target/w2/workspace"
