#!/bin/sh
# Build qt-server, copy this checkout's own build of it out of the shared target dir, run the live
# side-by-side check, remove the copy.
#   tools/bl sh tests/parity/run-live.sh
# (target/debug/qt-server is whichever checkout built last when several share one target dir, so
# the path comes from cargo's own report of the executable it built for this checkout.)
set -e
: "${QT_REFERENCE:=$PWD/reference}"
# Checkouts that share a target dir also share artifact names (cargo hashes workspace paths
# relative to the workspace root), so another checkout's newer build looks fresh to this one.
# Touching this checkout's sources makes cargo rebuild them.
find crates -name '*.rs' -exec touch {} +
EXE="$(cargo build -p qt-engine --bin qt-server --message-format=json-render-diagnostics \
  | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{let e="";for(const l of s.split("\n")){try{const j=JSON.parse(l);if(j.executable&&j.target&&j.target.name==="qt-server")e=j.executable}catch{}}process.stdout.write(e)})')"
[ -n "$EXE" ] || { echo "cargo didn't report the qt-server executable" >&2; exit 2; }
BIN="$(mktemp "${TMPDIR:-/tmp}/qt-live-bin-XXXXXX")"
trap 'rm -f "$BIN"' EXIT
cp "$EXE" "$BIN"
chmod +x "$BIN"
export QT_REFERENCE
set +e
QT_BIN="$BIN" node tests/parity/live-candles.mjs "$@"
exit $?
