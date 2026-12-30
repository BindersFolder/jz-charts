#!/bin/sh
# Puts the screens together in app/gen/public: a copy of the untouched original (reference/public)
# with this app's own files (app/screens) laid over it. reference/ itself is never edited, so the
# tests still compare against the original. Nothing is removed: a file left from an older version
# stops the build instead.
set -eu
cd "$(dirname "$0")"
mkdir -p gen/public
cp -R ../reference/public/. gen/public/
cp -R screens/. gen/public/
old=$(cd gen/public && find . -type f ! -name .DS_Store | while read -r f; do [ -e "../../../reference/public/$f" ] || [ -e "../../screens/$f" ] || echo "$f"; done)
if [ -n "$old" ]; then
  echo "stage.sh: app/gen/public has files from an older version. Delete them, then run this again:" >&2
  echo "$old" >&2
  exit 1
fi
# Daily resets (VWAP, session profiles, pivots) can follow a futures day instead of the UTC date.
ind=gen/public/lib/indicators.js
grep -q '^export function periodKey(t, period) {$' "$ind" || { echo "stage.sh: periodKey() not found in lib/indicators.js; the day-clock patch needs updating" >&2; exit 1; }
perl -pi -e 's/^export function periodKey\(t, period\) \{$/let dayClock = null;\nexport const useDayClock = (f) => { dayClock = f; };\nexport function periodKey(t, period) {\n  if (dayClock) t = dayClock(t);/' "$ind"
