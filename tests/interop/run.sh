#!/bin/sh
# Runs actl against programs that we did not write. It needs Rust, Node 22.13 or
# newer and a network. With uv it also runs the official A2A test kit.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
tck_commit=5e6f37c2d38eb3d7684686243c34d365c83df49b

(cd "$root" && cargo build --locked --bin actl)
(cd "$here/peers" && cargo build --locked)
(cd "$here/node" && npm ci --no-audit --no-fund --ignore-scripts)

if [ -z "${A2A_TCK:-}" ] && command -v uv >/dev/null 2>&1; then
    A2A_TCK="$here/.a2a-tck"
    if [ ! -d "$A2A_TCK/.git" ]; then
        git clone --quiet https://github.com/a2aproject/a2a-tck.git "$A2A_TCK"
    fi
    git -C "$A2A_TCK" checkout --quiet "$tck_commit"
    export A2A_TCK
fi
cd "$here/node" && npm test
