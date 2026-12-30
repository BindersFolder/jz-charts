#!/bin/sh
# One command that proves the engine against the original. On the build box, from the project root:
#   tools/bl sh tests/run-all.sh
#
# 1. Builds qt-server in RELEASE once and copies it to a private temp path; every harness below
#    runs that copy (QT_BIN), so a stale or another checkout's binary is never tested.
# 2. cargo test -p qt-engine --release (all Rust tests, js_lib_tests included), then the local-zone
#    test under TZ=UTC, America/New_York and Asia/Kolkata.
# 3. The ignored live tests (NETWORK: the real public sources): providers_live, and
#    market_info_live against the original's own answers fetched just before.
# 4. tests/http/server.test.mjs and tests/http/imports.test.mjs against the binary.
# 5. tests/parity/parity.mjs: offline side-by-side, every route.
# 6. tests/parity/live-candles.mjs: live side-by-side (NETWORK).
# Then one summary table; exits 1 if any suite FAILed. Network suites retry a failed item once
# after a pause; rate limiting (429/403, "isn't answering", timeouts) is reported as RATE, apart
# from mismatches, and doesn't fail the run on its own.
#
# Safety: PTQ_URL is a closed local port for everything (a real PTQ may listen on 127.0.0.1:8787);
# servers use random high ports and are stopped by the harness that started them (by PID); the
# temp folder (binary, logs) is removed on exit. Env: QT_SKIP_LIVE=1 skips the network suites.

set -u
ROOT_DIR="$(pwd)"
: "${QT_REFERENCE:=$ROOT_DIR/reference}"
export QT_REFERENCE
export PTQ_URL="http://127.0.0.1:9"
unset QT_OFFLINE
WORK="$(mktemp -d "${TMPDIR:-/tmp}/qt-run-all-XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
trap 'rm -rf "$WORK"; exit 130' INT TERM
RESULTS="$WORK/results"
: > "$RESULTS"
FAILED_LOGS=""

# suite | passed/total | PASS, FAIL or RATE | note
add() { printf '%s|%s|%s|%s\n' "$1" "$2" "$3" "$4" >> "$RESULTS"; }
fail_log() { FAILED_LOGS="$FAILED_LOGS $1"; }
step() { printf '\n==== %s\n' "$1" >&2; }
RATE_RE='429|403|rate limit|isn.t answering|timed out|couldn.t be reached|operation timed out'

# Sums "test result:" lines of cargo test output: prints "passed failed ignored".
cargo_counts() {
  grep -E '^test result:' "$1" | sed -E 's/.* ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored.*/\1 \2 \3/' \
    | awk '{p+=$1; f+=$2; i+=$3} END {print p+0, f+0, i+0}'
}

# ---------------------------------------------------------------- 1. release build
step "build qt-server (release)"
find crates -name '*.rs' -exec touch {} +   # a shared target dir: make cargo rebuild this checkout
cargo build --release -p qt-engine --bin qt-server --message-format=json-render-diagnostics > "$WORK/build.json" 2> "$WORK/build.log"
BUILD_RC=$?
EXE="$(node -e 'let s=require("fs").readFileSync(process.argv[1],"utf8"),e="";for(const l of s.split("\n")){try{const j=JSON.parse(l);if(j.executable&&j.target&&j.target.name==="qt-server")e=j.executable}catch{}}process.stdout.write(e)' "$WORK/build.json")"
if [ $BUILD_RC -ne 0 ] || [ -z "$EXE" ]; then
  add "build qt-server --release" "0/1" FAIL "see the build log"
  tail -40 "$WORK/build.log" >&2
  BIN=""
else
  BIN="$WORK/qt-server"
  cp "$EXE" "$BIN" && chmod +x "$BIN"
  add "build qt-server --release" "1/1" PASS "private copy of $(basename "$EXE")"
fi
export QT_BIN="$BIN"

# ---------------------------------------------------------------- 2. cargo test --release
step "cargo test -p qt-engine --release"
cargo test -p qt-engine --release > "$WORK/cargo.log" 2>&1
RC=$?
set -- $(cargo_counts "$WORK/cargo.log")
if [ $RC -eq 0 ]; then add "cargo test --release" "$1/$(($1 + $2))" PASS "$3 ignored (the live ones, below)"
else add "cargo test --release" "$1/$(($1 + $2))" FAIL "exit $RC"; fail_log "$WORK/cargo.log"; fi

step "local zone follows TZ"
ZP=0
for z in UTC America/New_York Asia/Kolkata; do
  if TZ=$z cargo test -q -p qt-engine --release --lib tz:: > "$WORK/tz.log" 2>&1; then ZP=$((ZP + 1)); else fail_log "$WORK/tz.log"; fi
done
[ $ZP -eq 3 ] && add "tz tests under 3 TZ values" "$ZP/3" PASS "UTC, America/New_York, Asia/Kolkata" || add "tz tests under 3 TZ values" "$ZP/3" FAIL ""

# ---------------------------------------------------------------- 3. live Rust tests (network)
# Runs the ignored tests of one test target; a failed test is run once more after a pause.
# $1 label, $2 test target, rest: extra env assignments.
live_cargo() {
  label="$1"; target="$2"; log="$WORK/live-$target.log"
  cargo test -p qt-engine --release --test "$target" -- --ignored --test-threads=1 > "$log" 2>&1
  rc=$?
  set -- $(cargo_counts "$log")
  passed=$1; failed=$2; total=$(($1 + $2)); note=""
  if [ $rc -ne 0 ]; then
    names="$(grep -E '^test .* FAILED$' "$log" | sed -E 's/^test (.*) \.\.\. FAILED$/\1/')"
    [ -n "$names" ] || names="__all__"
    sleep 30
    failed=0; rate=0
    for n in $names; do
      rlog="$WORK/live-$target-retry.log"
      if [ "$n" = "__all__" ]; then cargo test -p qt-engine --release --test "$target" -- --ignored --test-threads=1 > "$rlog" 2>&1
      else cargo test -p qt-engine --release --test "$target" -- --ignored --exact "$n" > "$rlog" 2>&1; fi
      if [ $? -eq 0 ]; then
        if [ "$n" = "__all__" ]; then set -- $(cargo_counts "$rlog"); passed=$1; total=$(($1 + $2)); else passed=$((passed + 1)); fi
      elif grep -qiE "$RATE_RE" "$rlog"; then rate=$((rate + 1)); cat "$rlog" >> "$log"
      else failed=$((failed + 1)); cat "$rlog" >> "$log"; fi
    done
    note="retried after 30 s"
    if [ $failed -gt 0 ]; then add "$label" "$passed/$total" FAIL "$note"; fail_log "$log"; return; fi
    if [ $rate -gt 0 ]; then add "$label" "$passed/$total" RATE "$rate rate-limited, $note"; return; fi
  fi
  add "$label" "$passed/$total" PASS "$note"
}

if [ "${QT_SKIP_LIVE:-}" = 1 ]; then
  add "live: providers_live (network)" "-" SKIP "QT_SKIP_LIVE=1"
  add "live: market_info_live (network)" "-" SKIP "QT_SKIP_LIVE=1"
else
  step "live: providers_live (network)"
  live_cargo "live: providers_live (network)" providers_live

  step "live: market_info_live (network)"
  # The original's answers for the same questions, from `node server.js` in a temp copy.
  EXPECT="$WORK/expect"; mkdir -p "$EXPECT"
  cat > "$WORK/original-answers.mjs" <<'EOF'
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
const [out] = process.argv.slice(2);
const ref = fs.mkdtempSync(path.join(os.tmpdir(), "qt-runall-ref-"));
const data = fs.mkdtempSync(path.join(os.tmpdir(), "qt-runall-data-"));
fs.cpSync(process.env.QT_REFERENCE, ref, { recursive: true, filter: (s) => !/[\\/](node_modules|data)$/.test(s) });
const env = { ...process.env, PORT: String(42000 + Math.floor(Math.random() * 7000)), QT_DATA_DIR: data };
delete env.QT_OFFLINE;
const child = spawn(process.execPath, ["server.js"], { cwd: ref, env, stdio: ["ignore", "pipe", "pipe"] });
const done = (code) => { try { child.kill("SIGTERM"); } catch {} fs.rmSync(ref, { recursive: true, force: true }); fs.rmSync(data, { recursive: true, force: true }); process.exit(code); };
let text = "";
const port = await new Promise((ok, no) => {
  child.stdout.on("data", (d) => { text += d; const m = /localhost:(\d+)/.exec(text); if (m) ok(m[1]); });
  child.on("exit", () => no(new Error("the original exited: " + text)));
  setTimeout(() => no(new Error("the original didn't start in 60 s")), 60000).unref();
}).catch((e) => { console.error(e.message); done(2); });
for (const [file, p] of [["news.json", "/api/news?symbol=AAPL"], ["fin-annual.json", "/api/financials?symbol=AAPL&frequency=annual"], ["fin-quarterly.json", "/api/financials?symbol=AAPL&frequency=quarterly"]]) {
  const r = await fetch(`http://127.0.0.1:${port}${p}`, { signal: AbortSignal.timeout(60000) }).catch((e) => ({ status: 0, text: async () => String(e) }));
  const body = await r.text();
  if (r.status !== 200) { console.error(`${p}: ${r.status} ${body.slice(0, 200)}`); done(3); }
  fs.writeFileSync(path.join(out, file), body);
  await new Promise((r) => setTimeout(r, 300));
}
done(0);
EOF
  if node "$WORK/original-answers.mjs" "$EXPECT" > "$WORK/expect.log" 2>&1; then
    QT_LIVE_EXPECT="$EXPECT" live_cargo "live: market_info_live (network)" market_info_live
  elif grep -qiE "$RATE_RE" "$WORK/expect.log"; then
    add "live: market_info_live (network)" "0/1" RATE "the original's own request was refused: $(head -c 120 "$WORK/expect.log")"
  else
    add "live: market_info_live (network)" "0/1" FAIL "couldn't get the original's answers"; fail_log "$WORK/expect.log"
  fi
fi

# ---------------------------------------------------------------- 4. HTTP tests
# node --test with the TAP reporter: "# tests N", "# pass N".
node_tests() {
  label="$1"; file="$2"; log="$WORK/$(basename "$file").log"
  if [ -z "$BIN" ]; then add "$label" "-" FAIL "no binary"; return; fi
  node --test --test-reporter=tap "$file" > "$log" 2>&1
  rc=$?
  tot=$(grep -E '^# tests [0-9]+' "$log" | tail -1 | awk '{print $3}')
  pas=$(grep -E '^# pass [0-9]+' "$log" | tail -1 | awk '{print $3}')
  if [ $rc -eq 0 ]; then add "$label" "${pas:-?}/${tot:-?}" PASS ""
  else add "$label" "${pas:-?}/${tot:-?}" FAIL "exit $rc"; fail_log "$log"; fi
}
step "http: server.test.mjs"
node_tests "http: server.test.mjs" tests/http/server.test.mjs
step "http: imports.test.mjs"
node_tests "http: imports.test.mjs" tests/http/imports.test.mjs

step "js: practice.test.mjs"
node_tests "js: practice.test.mjs" tests/js/practice.test.mjs
step "js: minute-path.test.mjs"
node_tests "js: minute-path.test.mjs" tests/js/minute-path.test.mjs
step "js: replay-speed.test.mjs"
node_tests "js: replay-speed.test.mjs" tests/js/replay-speed.test.mjs
step "js: history.test.mjs"
node_tests "js: history.test.mjs" tests/js/history.test.mjs
step "js: depth.test.mjs"
node_tests "js: depth.test.mjs" tests/js/depth.test.mjs
step "js: scanner.test.mjs"
node_tests "js: scanner.test.mjs" tests/js/scanner.test.mjs

# ---------------------------------------------------------------- 5. offline parity
step "parity (offline side-by-side)"
if [ -n "$BIN" ]; then
  node tests/parity/parity.mjs > "$WORK/parity.log" 2>&1
  rc=$?
  line="$(grep -E '^[0-9]+ routes PASS, [0-9]+ SHAPE, [0-9]+ DIFF' "$WORK/parity.log" | tail -1)"
  set -- $(printf '%s' "$line" | sed -E 's/^([0-9]+) routes PASS, ([0-9]+) SHAPE, ([0-9]+) DIFF.*/\1 \2 \3/')
  if [ -n "$line" ]; then counts="$(($1 + $2))/$(($1 + $2 + $3))"; note="$1 PASS, $2 SHAPE, $3 DIFF"; else counts="?"; note="no summary line"; fi
  if [ $rc -eq 0 ]; then add "parity (offline, every route)" "$counts" PASS "$note"
  else add "parity (offline, every route)" "$counts" FAIL "$note"; fail_log "$WORK/parity.log"; fi
else add "parity (offline, every route)" "-" FAIL "no binary"; fi

# ---------------------------------------------------------------- 6. live side-by-side
if [ "${QT_SKIP_LIVE:-}" = 1 ]; then
  add "live-candles (network)" "-" SKIP "QT_SKIP_LIVE=1"
elif [ -n "$BIN" ]; then
  step "live-candles (live side-by-side, network)"
  node tests/parity/live-candles.mjs > "$WORK/live-candles.log" 2>&1
  rc=$?
  line="$(grep -E '^LIVE-SUMMARY ' "$WORK/live-candles.log" | tail -1)"
  v() { printf '%s' "$line" | tr ' ' '\n' | grep "^$1=" | cut -d= -f2; }
  ok=$(v ok); diff=$(v diff); rate=$(v rate); vary=$(v vary); total=$(v total)
  if [ -z "$line" ]; then add "live-candles (network)" "?" FAIL "exit $rc, no summary"; fail_log "$WORK/live-candles.log"
  elif [ "$diff" -gt 0 ] || [ $rc -ne 0 ]; then add "live-candles (network)" "$((ok + vary))/$total" FAIL "$diff DIFF, $rate RATE, $vary VARY"; fail_log "$WORK/live-candles.log"
  elif [ "$rate" -gt 0 ]; then add "live-candles (network)" "$((ok + vary))/$total" RATE "$rate rate-limited, $vary VARY, 0 DIFF"
  else add "live-candles (network)" "$((ok + vary))/$total" PASS "$vary VARY (upstream row order)"; fi
  grep -A30 -E '^(Mismatches|Rate limited|Same values, other key order)' "$WORK/live-candles.log" >&2
fi

# ---------------------------------------------------------------- summary
for f in $FAILED_LOGS; do
  printf '\n---- last lines of %s\n' "$(basename "$f")"
  tail -40 "$f"
done
printf '\n%-36s %-13s %-6s %s\n' "Suite" "Passed/Total" "Result" "Note"
printf '%-36s %-13s %-6s %s\n' "-----" "------------" "------" "----"
while IFS='|' read -r s c r n; do printf '%-36s %-13s %-6s %s\n' "$s" "$c" "$r" "$n"; done < "$RESULTS"
if grep -q '|FAIL|' "$RESULTS"; then
  printf '\nFAIL\n'; exit 1
fi
if grep -q '|RATE|' "$RESULTS"; then printf '\nPASS (some network checks were rate limited; see RATE)\n'; else printf '\nPASS\n'; fi
exit 0
