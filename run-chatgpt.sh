#!/usr/bin/env bash
set -uo pipefail
SID="${1:?Usage: run-chatgpt.sh SESSION_ID [MAX_LOOPS]}"
MAX_LOOPS="${2:-600}"
BATCH="${BATCH:-3}"
MAX_BATCHES="${MAX_BATCHES:-3}"
TIMEOUT_MS="${TIMEOUT_MS:-240000}"
MAX_CONSEC_TIMEOUTS="${MAX_CONSEC_TIMEOUTS:-5}"
MAX_CONSEC_429="${MAX_CONSEC_429:-8}"
ACCT="${ACCT:-}"
RUN_ID="${RUN_ID:-}"
REPO="${REPO:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)}"
# The folder chosen in the app; without a built CLI, the old default.
DB="${DB:-$("$REPO/target/release/notebooks" home 2>/dev/null || echo "${NOTEBOOKS_HOME:-$HOME/Memory}")/.data/archive.sqlite}"
STAGE="${STAGE:-/tmp/notebooks-playwriter-scripts}"
BLOCKED="${BLOCKED:-$STAGE/chatgpt-blocked.json}"
BLOCKED_PERSIST="${BLOCKED_PERSIST:-$(dirname -- "$DB")/chatgpt-blocked.json}"
LOCK="${LOCK:-$REPO/target/chatgpt-resume.lock}"
PLAYWRITER_BIN="${PLAYWRITER_BIN:-$HOME/.local/bin/playwriter}"

# Resolve the account from the archive, not a machine-specific default.
selection=$(python3 - "$DB" "$RUN_ID" "$ACCT" <<'PYSELECT'
import pathlib, re, sqlite3, sys
db = pathlib.Path(sys.argv[1]).resolve()
if not db.is_file() or db.name != "archive.sqlite" or db.parent.name != ".data":
    sys.exit("Expected an existing .data/archive.sqlite")
with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as conn:
    rows = conn.execute("""SELECT r.id,r.account,
      EXISTS(SELECT 1 FROM web_sync_item i WHERE i.run=r.id AND i.done=0)
      FROM web_sync_run r WHERE r.service='chatgpt'""").fetchall()
    if sys.argv[2]: rows = [r for r in rows if str(r[0]) == sys.argv[2]]
    if sys.argv[3]: rows = [r for r in rows if r[1] == sys.argv[3]]
    if not sys.argv[2]:
        unfinished = [r for r in rows if r[2]]
        if unfinished: rows = unfinished
    if len(rows) != 1:
        sys.exit("Expected one ChatGPT checkpoint; specify RUN_ID or ACCT")
    run, account, _ = rows[0]
    if not re.fullmatch(r"[A-Za-z0-9_:-]+", account):
        sys.exit("Unsupported account identifier")
    print(run, account)
PYSELECT
) || exit 1
read -r RUN_ID ACCT <<< "$selection"
ARCHIVE_ROOT=$(dirname -- "$(dirname -- "$(realpath -- "$DB")")")

persist_blocked() {
  if [ -f "$BLOCKED" ] && [ "$BLOCKED" != "$BLOCKED_PERSIST" ]; then
    mkdir -p "$(dirname "$BLOCKED_PERSIST")"
    local tmp="${BLOCKED_PERSIST}.tmp.$$"
    cp -f "$BLOCKED" "$tmp" && mv -f "$tmp" "$BLOCKED_PERSIST"
  fi
}

mkdir -p "$(dirname "$LOCK")" "$STAGE/extension"
if [ ! -f "$BLOCKED" ] && [ -f "$BLOCKED_PERSIST" ]; then
  mkdir -p "$(dirname "$BLOCKED")"
  cp -f "$BLOCKED_PERSIST" "${BLOCKED}.tmp.$$" && mv -f "${BLOCKED}.tmp.$$" "$BLOCKED"
fi
exec 9>"$LOCK"
if ! flock -n 9; then
  echo "ERROR: another run-chatgpt.sh holds $LOCK" >&2
  exit 3
fi

cp -f "$REPO/extension/chatgpt.js" "$REPO/extension/sync.js" "$STAGE/extension/"
cp -f "$REPO/manual.mjs" "$REPO/resume.mjs" "$STAGE/"

consec_timeouts=0
consec_429=0
cur_batch="$BATCH"
cur_max_batches="$MAX_BATCHES"

for ((i=1; i<=MAX_LOOPS; i++)); do
  STATS=$(python3 - "$DB" "$RUN_ID" "$BLOCKED" <<'PY'
import json, os, sqlite3, sys
from urllib.parse import quote
db, run_id, blocked_path = sys.argv[1], int(sys.argv[2]), sys.argv[3]
if not os.path.exists(db):
    print(f"ERROR: DB not found: {db}", file=sys.stderr)
    sys.exit(1)
c = sqlite3.connect(f"file:{quote(os.path.abspath(db))}?mode=ro", uri=True)
try:
    done = c.execute("select count(*) from web_sync_item where run=? and done=1", (run_id,)).fetchone()[0]
    pending_ids = [r[0] for r in c.execute("select cid from web_sync_item where run=? and done=0", (run_id,)).fetchall()]
finally:
    c.close()
blocked = {}
if os.path.exists(blocked_path):
    try:
        parsed = json.load(open(blocked_path, encoding="utf-8"))
    except Exception as e:
        print(f"ERROR: corrupt blocked file {blocked_path}: {e}", file=sys.stderr)
        sys.exit(1)
    if not isinstance(parsed, dict):
        print(f"ERROR: blocked file {blocked_path} must be a JSON object", file=sys.stderr)
        sys.exit(1)
    blocked = parsed
blocked_pending = sum(1 for cid in pending_ids if cid in blocked)
active_pending = len(pending_ids) - blocked_pending
print(f"{done} {len(pending_ids)} {blocked_pending} {active_pending}")
PY
)
  STATS_RC=$?
  if [ "$STATS_RC" -ne 0 ]; then
    echo "[loop $i] failed to read run stats (rc=$STATS_RC) — stopping." >&2
    exit 1
  fi
  read -r DONE PENDING BLOCKED_N ACTIVE_PENDING <<< "$STATS"
  echo "[loop $i] done=$DONE pending=$PENDING blocked=$BLOCKED_N active=$ACTIVE_PENDING (batch=$cur_batch maxBatches=$cur_max_batches)"
  if [ "$PENDING" -eq 0 ]; then
    echo "DONE: ChatGPT done=$DONE total=$((DONE+PENDING)) (pending=0)."
    exit 0
  fi
  if [ "$ACTIVE_PENDING" -eq 0 ]; then
    persist_blocked
    echo "BLOCKED: ChatGPT incomplete done=$DONE total=$((DONE+PENDING)) pending=$PENDING blocked=$BLOCKED_N (active pending=0)." >&2
    exit 6
  fi
  persist_blocked
  t0=$(date +%s)
  runner_config=$(python3 - "$REPO" "$STAGE" "$ACCT" "$BLOCKED" "$ARCHIVE_ROOT" <<'PYCONFIG'
import json, sys
print(json.dumps(dict(zip(("repoDir","scriptsDir","expectedAccount","blockedFile","archiveRoot"),sys.argv[1:]))))
PYCONFIG
) || exit 1
  OUT=$("$PLAYWRITER_BIN" -s "$SID" --timeout "$TIMEOUT_MS" -e "
    const fs = await import('node:fs');
    state.service = 'chatgpt';
    Object.assign(state, $runner_config);
    state.maxBatches = $cur_max_batches;
    state.batch = $cur_batch;
    const code = fs.readFileSync(state.scriptsDir + '/resume.mjs', 'utf8');
    await new Function('context', 'state', 'console', 'return (async () => {' + code + '})();')(context, state, console);
  " 2>&1)
  RC=$?
  persist_blocked
  dt=$(( $(date +%s) - t0 ))
  FILTERED=$(echo "$OUT" | grep -v '^\[WARNING\] New page opened')
  echo "$FILTERED" | grep -E "^\[log\] (batch|finished:)|quarantined|Error|error|timed out|Unrecognized|failed" | tail -n 12
  if [ "$RC" -ne 0 ]; then
    if echo "$FILTERED" | grep -qiE "timed out after [0-9]+|TimeoutError|ETIMEDOUT|playwriter.*timed out"; then
      consec_timeouts=$((consec_timeouts + 1))
      echo "[loop $i] timeout #${consec_timeouts}/${MAX_CONSEC_TIMEOUTS} after ${dt}s — backing off to batch=1 maxBatches=1 and retrying..."
      if [ "$consec_timeouts" -ge "$MAX_CONSEC_TIMEOUTS" ]; then
        echo "[loop $i] aborting after $MAX_CONSEC_TIMEOUTS consecutive timeouts." >&2
        exit 4
      fi
      cur_batch=1
      cur_max_batches=1
      sleep 5
      continue
    fi
    if echo "$FILTERED" | grep -qE "api-http:429|file-http:429|Too Many Requests"; then
      consec_429=$((consec_429 + 1))
      wait_s=$((consec_429 * 20))
      if [ "$wait_s" -gt 60 ]; then wait_s=60; fi
      echo "[loop $i] rate-limited (429) #${consec_429}/${MAX_CONSEC_429} after ${dt}s — sleeping ${wait_s}s and retrying..."
      if [ "$consec_429" -ge "$MAX_CONSEC_429" ]; then
        echo "[loop $i] aborting after $MAX_CONSEC_429 consecutive 429s." >&2
        exit 5
      fi
      cur_batch=1
      cur_max_batches=1
      sleep "$wait_s"
      continue
    fi
    echo "[loop $i] REAL ERROR (rc=$RC, ${dt}s) — stopping cleanly for inspection."
    echo "$FILTERED" | tail -n 20
    exit 1
  fi
  consec_timeouts=0
  consec_429=0
  cur_batch="$BATCH"
  cur_max_batches="$MAX_BATCHES"
  sleep 1
done
echo "MAX_LOOPS ($MAX_LOOPS) reached."
exit 2
