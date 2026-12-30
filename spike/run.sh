#!/bin/sh
# Run on the build box (via tools/bl, from the project root): build, run QuickJS + Node, diff.
# From the Mac:
#   tools/bl sh spike/run.sh 2> spike/results/stderr.txt | tar xf - -C spike/results
# stdout is a tar of the three JSON results; progress goes to stderr.
set -e
cargo build --release -p qt-spike >&2
mkdir -p spike/out
timeout 900 "${CARGO_TARGET_DIR:-target}/release/qt-spike" reference spike/bad-custom spike/out > spike/out/quickjs.json
echo "quickjs done" >&2
timeout 300 node spike/node-bench.mjs reference spike/out > spike/out/node.json
echo "node done" >&2
node spike/compare.mjs spike/out > spike/out/compare.json
echo "compare done" >&2
tar cf - -C spike/out quickjs.json node.json compare.json
