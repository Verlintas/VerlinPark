#!/usr/bin/env bash
# Explicit live two-task TeamPlan smoke. The key is never stored here.
#
# Required:
#   DEEPSEEK_API_KEY or VERLINPARK_LIVE_API_KEY
#   DEEPSEEK_MODEL (for example deepseek-v4.1-flash-1017)
# Optional:
#   DEEPSEEK_BASE_URL (default: https://api.deepseek.com)
#   SMOKE_TOKEN_BUDGET (default: 1500000)
#   SMOKE_TIMEOUT_SECS (default: 1800)
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"

API_KEY=${DEEPSEEK_API_KEY:-${VERLINPARK_LIVE_API_KEY:-}}
[[ -n "$API_KEY" ]] || { echo "error: set DEEPSEEK_API_KEY or VERLINPARK_LIVE_API_KEY" >&2; exit 2; }
[[ -n "${DEEPSEEK_MODEL:-}" ]] || { echo "error: set DEEPSEEK_MODEL" >&2; exit 2; }
BASE_URL=${DEEPSEEK_BASE_URL:-https://api.deepseek.com}
TOKEN_BUDGET=${SMOKE_TOKEN_BUDGET:-1500000}
TIMEOUT_SECS=${SMOKE_TIMEOUT_SECS:-1800}
AUTO=${SMOKE_AUTO:-0}
TASKS=${SMOKE_TASKS:-2}
AUTO_INITIAL=${SMOKE_AUTO_INITIAL:-500000}
AUTO_HARD=${SMOKE_AUTO_HARD:-4000000}

DATA=$(mktemp -d "${TMPDIR:-/tmp}/vp-team-data.XXXXXX")
REPO=$(mktemp -d "${TMPDIR:-/tmp}/vp-team-repo.XXXXXX")
DAEMON_PID=""
CLEANUP_STATUS=0
cleanup() {
    CLEANUP_STATUS=$?
    if [[ -n "$DAEMON_PID" ]]; then kill "$DAEMON_PID" 2>/dev/null || true; wait "$DAEMON_PID" 2>/dev/null || true; fi
    if [[ "${SMOKE_KEEP:-0}" == "1" || "$CLEANUP_STATUS" != "0" ]]; then
        echo "kept smoke data: $DATA" >&2
        echo "kept smoke repo: $REPO" >&2
        tail -80 "$DATA/daemon.log" >&2 || true
    else
        rm -rf "$DATA" "$REPO"
    fi
}
trap cleanup EXIT

VP="$ROOT/target/debug/vp"
DAEMON="$ROOT/target/debug/verlinpadd"
echo "== build =="
cargo build -q -p vp-daemon -p vp-cli

git -C "$REPO" init -q
printf '# Live team smoke\n' > "$REPO/README.md"
git -C "$REPO" add README.md
git -C "$REPO" -c user.email=smoke@example.com -c user.name='Live Team Smoke' commit -qm initial

VERLINPARK_DATA_DIR="$DATA" \
VERLINPARK_API_KEY="$API_KEY" \
VERLINPARK_BASE_URL="$BASE_URL" \
VERLINPARK_MODEL="$DEEPSEEK_MODEL" \
VERLINPARK_MAX_TOKENS=2048 \
VERLINPARK_APPROVAL_MODE=unattended \
VERLINPARK_TASK_SCHEDULER=0 \
"$DAEMON" --data-dir "$DATA" > "$DATA/daemon.log" 2>&1 &
DAEMON_PID=$!
for _ in $(seq 1 150); do [[ -f "$DATA/run/daemon.json" ]] && break; sleep 0.2; done
[[ -f "$DATA/run/daemon.json" ]] || { tail -40 "$DATA/daemon.log" >&2; exit 1; }

PROJECT_JSON=$("$VP" --data-dir "$DATA" --json project-add "$REPO" --name live-team)
PROJECT=$(printf '%s' "$PROJECT_JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
"$VP" --data-dir "$DATA" --json custos-policy-set "$PROJECT" --acknowledge-observer >/dev/null

case "$TASKS" in
    2)
        PROMPT='Create a two-task TeamPlan in one department named Core, then submit and run it. T1: create app/calc.py with add(a,b) and subtract(a,b), plus tests/test_calc.py using unittest. T2: create app/greet.py with greet(name) returning "Hello, <name>!", plus tests/test_greet.py using unittest. Write scopes must be disjoint: T1 = app/calc.py, tests/test_calc.py; T2 = app/greet.py, tests/test_greet.py. Both tasks must run their tests and commit. Do not modify README.md. After both tasks merge, report the plan result.'
        ;;
    3)
        PROMPT='Create a three-task TeamPlan in one department named Core, then submit and run it. T1: create app/calc.py with add(a,b) and subtract(a,b), plus tests/test_calc.py using unittest. T2: create app/greet.py with greet(name) returning "Hello, <name>!", plus tests/test_greet.py using unittest. T3: create app/stats.py with mean(values) and median(values), plus tests/test_stats.py using unittest. Write scopes must be disjoint: T1 = app/calc.py, tests/test_calc.py; T2 = app/greet.py, tests/test_greet.py; T3 = app/stats.py, tests/test_stats.py. All tasks must run their tests and commit. Do not modify README.md. After all tasks merge, report the plan result.'
        ;;
    *) echo "error: SMOKE_TASKS must be 2 or 3" >&2; exit 2 ;;
esac

if [[ "$AUTO" == "1" ]]; then
    "$VP" --data-dir "$DATA" --json project-auto-budget-set "$PROJECT" \
        --enabled true \
        --initial-token-budget "$AUTO_INITIAL" \
        --hard-token-cap "$AUTO_HARD" \
        --hard-wall-clock-secs "$TIMEOUT_SECS" \
        --extend-ratio 0.25 \
        --max-multiplier 8 \
        --max-turns-per-run 40 >/dev/null
    SESSION_JSON=$("$VP" --data-dir "$DATA" --json session-new "$PROJECT" "$PROMPT" --auto --max-token "$AUTO_HARD" --max-hours "$(python3 -c "print($TIMEOUT_SECS/3600)")")
else
    SESSION_JSON=$("$VP" --data-dir "$DATA" --json session-new "$PROJECT" "$PROMPT" --token-budget "$TOKEN_BUDGET" --time-budget-secs "$TIMEOUT_SECS")
fi
SESSION=$(printf '%s' "$SESSION_JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
echo "session=$SESSION"

STATUS=unknown
for _ in $(seq 1 700); do
    SESSIONS=$("$VP" --data-dir "$DATA" --json sessions --project "$PROJECT" 2>/dev/null || true)
    STATUS=$(printf '%s' "$SESSIONS" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(next((r["status"] for r in d["sessions"] if r["id"]==sys.argv[1]), "missing"))' "$SESSION" 2>/dev/null || echo missing)
    case "$STATUS" in idle|paused|failed|cancelled|landed|missing) break ;; esac
    sleep 3
done
echo "status=$STATUS"
if [[ "$STATUS" != "idle" ]]; then
    "$VP" --data-dir "$DATA" --json tasks --session "$SESSION" >&2 || true
    "$VP" --data-dir "$DATA" --json queue "$SESSION" >&2 || true
    "$VP" --data-dir "$DATA" events "$SESSION" --limit 160 >&2 || true
fi
"$VP" --data-dir "$DATA" --json usage "$SESSION" | python3 -c 'import json,sys; t=json.load(sys.stdin)["totals"]; print("calls=%s input=%s output=%s cache_read=%s hit=%.6f" % (t["calls"],t["input_tokens"],t["output_tokens"],t["cache_read_tokens"],t["cache_hit_ratio"]))'
"$VP" --data-dir "$DATA" --json tasks --session "$SESSION" > "$DATA/tasks.json"
"$VP" --data-dir "$DATA" --json queue "$SESSION" > "$DATA/queue.json"

WORKTREE=$(find "$DATA/worktrees" -type f -path '*/app/calc.py' -print -quit 2>/dev/null | xargs -r dirname | xargs -r dirname)
if [[ -z "$WORKTREE" ]]; then
    echo "error: no worktree with app/calc.py" >&2
    "$VP" --data-dir "$DATA" --json tasks --session "$SESSION" >&2 || true
    "$VP" --data-dir "$DATA" --json queue "$SESSION" >&2 || true
    "$VP" --data-dir "$DATA" events "$SESSION" --limit 160 >&2 || true
    exit 1
fi
test -f "$WORKTREE/app/calc.py"
test -f "$WORKTREE/tests/test_calc.py"
test -f "$WORKTREE/app/greet.py"
test -f "$WORKTREE/tests/test_greet.py"
if [[ "$TASKS" == "3" ]]; then
    test -f "$WORKTREE/app/stats.py"
    test -f "$WORKTREE/tests/test_stats.py"
fi
(cd "$WORKTREE" && python3 -m unittest discover -s tests -v > "$DATA/tests.log" 2>&1) || { cat "$DATA/tests.log" >&2; exit 1; }
grep -Eq "Ran [0-9]+ tests" "$DATA/tests.log" || { cat "$DATA/tests.log" >&2; exit 1; }
grep -q "^OK" "$DATA/tests.log" || { cat "$DATA/tests.log" >&2; exit 1; }

python3 - "$DATA/tasks.json" "$DATA/queue.json" <<'PY'
import json, sys
tasks=json.load(open(sys.argv[1]))["tasks"]
queue=json.load(open(sys.argv[2]))["entries"]
expected = int(__import__("os").environ.get("SMOKE_TASKS", "2"))
assert len(tasks) >= expected, tasks
assert all(t["status"]=="completed" for t in tasks[:expected]), tasks
merged=[e for e in queue if e["status"]=="merged"]
assert len(merged) >= expected, queue
print("tasks=%d completed; queue merged=%d; all modules and tests present" % (expected, len(merged)))
PY

echo "live TeamPlan smoke passed ($TASKS task(s), auto=$AUTO, status=$STATUS); key was never written to disk"
