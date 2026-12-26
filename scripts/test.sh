#!/usr/bin/env bash
# Runs every wallplan test in one go:
#   1. Rust tests and lint for the whole workspace
#   2. a syntax check of the browser test scripts
#   3. the headless-Chrome suite on a stand-in server and on the self-contained export
#   4. the same suite on a real `wallplan serve` of the demo shop (`wallplan demo`)
#
#   scripts/test.sh              everything
#   scripts/test.sh --quick      only 1 and 2 (no Chrome needed)
#   OUT=dir scripts/test.sh      keep screenshots and the demo map there (default: a new temp folder)
#   PORT=4399 CHROME=/path/to/chrome scripts/test.sh
set -euo pipefail
shopt -s inherit_errexit 2>/dev/null || true
cd "$(dirname "$0")/.."
QUICK=0; [[ "${1:-}" == "--quick" ]] && QUICK=1
OUT=${OUT:-$(mktemp -d "${TMPDIR:-/tmp}/wallplan-test.XXXXXX")}
PORT=${PORT:-4399}
mkdir -p "$OUT"
# never sync with a real NAS from the tests (the one deliberate end-to-end run is
# `cargo test -p wallplan --test nas_e2e -- --ignored --nocapture`)
export WALLPLAN_NAS=0
step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }

step "Rust tests"
cargo test --workspace 2>&1 | grep -E "^test result|FAILED|panicked|^error" \
  | awk '/^test result/ {p+=$4; f+=$6; next} {print; f++} END {print "total: " p " passed, " f " failed"; exit f>0}'

step "Lint"
cargo clippy --workspace --all-targets -q -- -D warnings
echo "clippy: clean"

step "Browser scripts parse"
for f in crates/wallplan-viewer/tests/browser/*.mjs; do node --check "$f"; done
echo "node --check: ok"

if [[ $QUICK == 1 ]]; then echo; echo "all quick checks passed"; exit 0; fi

step "Demo shop, mapped and served on port $PORT"
cargo build --release -q -p wallplan
W=$PWD/target/release/wallplan
DEMO=$OUT/demo
"$W" demo --dir "$DEMO" --no-serve | grep -E "^DEMO|^LINKS|^VIEW|^ASSIGNMENT"
"$W" serve "$DEMO" --port "$PORT" --no-open >"$OUT/serve.log" 2>&1 &
trap '"$W" serve "$DEMO" --stop >/dev/null 2>&1 || true' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$PORT/" -o "$OUT/page.html" && break; sleep 0.2; done
TOKEN=$(grep -o '"token":"[^"]*"' "$OUT/page.html" | head -1 | cut -d'"' -f4)
[[ -n "$TOKEN" ]] || { echo "the server didn't start: see $OUT/serve.log"; exit 1; }

step "Browser suite: stand-in server, export, and the real server"
(cd crates/wallplan-viewer/tests/browser && node run.mjs --out "$OUT/browser" --real "http://127.0.0.1:$PORT/?t=$TOKEN") \
  | grep -vE "^ok   [a-z]+: .* · " || true
# run.mjs prints FAIL lines and exits non-zero on a failure; the pipe hides its status, so read its summary
node -e 'const s = require(process.argv[1]); const bad = s.filter((r) => r.failed);
  bad.forEach((r) => console.error(`FAIL ${r.name}: ${r.failed} check(s)`)); process.exit(bad.length ? 1 : 0)' "$OUT/browser/summary.json"

echo
echo "all checks passed · screenshots: $OUT/browser · demo map: $DEMO/wallplan"
