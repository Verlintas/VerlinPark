#!/bin/bash
# CUSTOS Advanced SELFTEST-01 disposable-VM drill.
#
# MUST run as root on a disposable macOS 14+ VM. It installs root LaunchDaemons,
# creates _custos_* users/groups, signs a SELFTEST-01 intent as core+warden,
# executes it, checks ownership/modes/negative cases, verifies the audit chain,
# and uninstalls. No network, no LLM, no Apple signing.
#
# Usage:
#   sudo ./scripts/custos-advanced-selftest.sh [--purge-users] [--skip-build] [--keep-installed] [--daemon-challenge-pubkey PATH]
#
# --skip-build uses prebuilt target/release/custos-* binaries (copy them from a
# matching macOS host when the VM has no Rust toolchain). --keep-installed
# skips the final uninstall so a follow-up L2 (RPR-01) drill can use the ring;
# the cleanup path still uninstalls if SELFTEST-01 fails.
#
# The script never touches ~/Library/Application Support/VerlinPark.

set -u
set -o pipefail
umask 077

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CARGO_BIN="${CARGO:-$(command -v cargo || true)}"
BIN_DIR="$REPO_ROOT/target/release"
ROOT_DIR="${CUSTOS_ROOT:-/Library/Application Support/VerlinParkCustos}"
LAUNCH_DIR="${CUSTOS_LAUNCH_DAEMONS:-/Library/LaunchDaemons}"
ROLE_ROOT="${CUSTOS_ROLE_STATE_ROOT:-/var/db/verlinpark-custos}"
EVIDENCE_OVERRIDE="${CUSTOS_EVIDENCE:-}"
SIGN_ROOT_OVERRIDE="${CUSTOS_SIGN_ROOT:-}"
unsafe_tmp_path() {
  local parent
  parent="$(/usr/bin/dirname "$1")"
  case "$parent" in
    /var/tmp|/private/var/tmp) ;;
    *) return 0 ;;
  esac
  case "$1" in
    */../*|*/./*|*/) return 0 ;;
  esac
  return 1
}
if [ -n "$SIGN_ROOT_OVERRIDE" ]; then
  if unsafe_tmp_path "$SIGN_ROOT_OVERRIDE"; then
    echo "CUSTOS_SIGN_ROOT must be under /var/tmp without dot components: $SIGN_ROOT_OVERRIDE" >&2
    exit 2
  fi
  if [ -e "$SIGN_ROOT_OVERRIDE" ] || [ -L "$SIGN_ROOT_OVERRIDE" ]; then
    echo "CUSTOS_SIGN_ROOT must not already exist: $SIGN_ROOT_OVERRIDE" >&2
    exit 2
  fi
fi
if [ -n "$EVIDENCE_OVERRIDE" ]; then
  if unsafe_tmp_path "$EVIDENCE_OVERRIDE"; then
    echo "CUSTOS_EVIDENCE must be under /var/tmp without dot components: $EVIDENCE_OVERRIDE" >&2
    exit 2
  fi
  if [ -e "$EVIDENCE_OVERRIDE" ] || [ -L "$EVIDENCE_OVERRIDE" ]; then
    echo "CUSTOS_EVIDENCE must not already exist: $EVIDENCE_OVERRIDE" >&2
    exit 2
  fi
fi
PURGE_USERS=0
SKIP_BUILD="${CUSTOS_SKIP_BUILD:-0}"
KEEP_INSTALLED=0
DAEMON_CHALLENGE_PUBKEY="${CUSTOS_DAEMON_CHALLENGE_PUBKEY:-}"
for arg in "$@"; do
  case "$arg" in
    --purge-users) PURGE_USERS=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --keep-installed) KEEP_INSTALLED=1 ;;
    --daemon-challenge-pubkey=*) DAEMON_CHALLENGE_PUBKEY="${arg#*=}" ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done
PURGE_USERS_FLAG=""
if [ "$PURGE_USERS" = 1 ]; then PURGE_USERS_FLAG="--purge-users"; fi

if [ "$(id -u)" != "0" ]; then
  echo "custos-advanced-selftest: must run as root" >&2
  exit 1
fi
if [ "$SKIP_BUILD" = 0 ] && [ -z "$CARGO_BIN" ]; then
  echo "custos-advanced-selftest: cargo not found (or pass --skip-build)" >&2
  exit 1
fi
if [ -n "$EVIDENCE_OVERRIDE" ]; then
  EVIDENCE="$EVIDENCE_OVERRIDE"
  /bin/mkdir -m 0700 "$EVIDENCE" || { echo "cannot create $EVIDENCE" >&2; exit 1; }
else
  EVIDENCE="$(/usr/bin/mktemp -d /var/tmp/custos-advanced-selftest.XXXXXX)" \
    || { echo "cannot create evidence directory" >&2; exit 1; }
fi
if [ -n "$SIGN_ROOT_OVERRIDE" ]; then
  SIGN_ROOT="$SIGN_ROOT_OVERRIDE"
  /bin/mkdir -m 0700 "$SIGN_ROOT" || { echo "cannot create $SIGN_ROOT" >&2; exit 1; }
else
  SIGN_ROOT="$(/usr/bin/mktemp -d /var/tmp/custos-advanced-sign.XXXXXX)" \
    || { echo "cannot create signing directory" >&2; exit 1; }
fi
/bin/chmod 0711 "$SIGN_ROOT" || { echo "cannot chmod $SIGN_ROOT" >&2; exit 1; }
/bin/chmod 0700 "$EVIDENCE" || { echo "cannot chmod $EVIDENCE" >&2; exit 1; }
LOG="$EVIDENCE/selftest.log"
INSTALL_OUT="$EVIDENCE/install.out"
exec > >(tee -a "$LOG") 2>&1

RESULT=pass
CHECKS=0
FAILED=0
INSTALLED=0
INSTALL_ATTEMPTED=0
INSTALL_ID=""
EPOCH=""
TARGET=""

pass() { CHECKS=$((CHECKS + 1)); }
fail() {
  RESULT=fail
  FAILED=$((FAILED + 1))
  echo "FAIL: $*" >&2
  exit 1
}

run_ok() {
  echo "== $*"
  if "$@"; then pass; else fail "command failed: $*"; fi
}

run_fail() {
  echo "== expect failure: $*"
  if "$@"; then fail "command unexpectedly succeeded: $*"; else pass; fi
}

assert_file() {
  local path="$1" expected="$2" actual
  [ -e "$path" ] || fail "missing $path"
  actual="$(stat -f '%Su %Sg %Lp' "$path")"
  if [ "$actual" = "$expected" ]; then
    pass
  else
    fail "ownership/mode $path: expected [$expected], got [$actual]"
  fi
}

assert_absent() {
  local path="$1"
  if [ -e "$path" ]; then fail "unexpected path exists: $path"; else pass; fi
}

write_summary() {
  local code="$1"
  {
    printf '{\n'
    printf '  "result": "%s",\n' "$RESULT"
    printf '  "exit_code": %s,\n' "$code"
    printf '  "checks": %s,\n' "$CHECKS"
    printf '  "failed": %s,\n' "$FAILED"
    printf '  "root": "%s",\n' "$ROOT_DIR"
    printf '  "launch_daemons": "%s",\n' "$LAUNCH_DIR"
    printf '  "role_state_root": "%s",\n' "$ROLE_ROOT"
    printf '  "install_id": "%s",\n' "$INSTALL_ID"
    printf '  "epoch": "%s",\n' "$EPOCH"
    printf '  "selftest_target": "%s",\n' "$TARGET"
    if [ "$KEEP_INSTALLED" = 1 ]; then
      printf '  "kept_installed": true,\n'
    else
      printf '  "kept_installed": false,\n'
    fi
    printf '  "evidence": "%s"\n' "$EVIDENCE"
    printf '}\n'
  } > "$EVIDENCE/summary.json"
}

cleanup() {
  local code=$?
  trap - EXIT
  if [ "$INSTALLED" = 1 ] || { [ "$INSTALL_ATTEMPTED" = 1 ] && [ -e "$ROOT_DIR" ]; }; then
    echo "== cleanup: uninstall --yes --purge $PURGE_USERS_FLAG"
    "$BIN_DIR/custos-install" uninstall --yes --purge $PURGE_USERS_FLAG \
      --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" \
      --role-state-root "$ROLE_ROOT" >> "$LOG" 2>&1 || true
    INSTALLED=0
  fi
  if [ -e "$SIGN_ROOT" ]; then
    rm -rf "$SIGN_ROOT"
  fi
  write_summary "$code"
  exit "$code"
}
trap cleanup EXIT

echo "CUSTOS Advanced SELFTEST-01 drill"
echo "evidence: $EVIDENCE"
assert_file "$EVIDENCE" "root wheel 700"
if [ -e "$ROOT_DIR/install.json" ] || [ -e "$ROOT_DIR/public/advanced.json" ]; then
  fail "an Advanced install already exists at $ROOT_DIR; uninstall it first"
fi
if [ -e "$ROOT_DIR" ]; then
  fail "state root already exists before dry-run: $ROOT_DIR"
fi
for label in root-monitor root-executor core warden anchor sentinel; do
  assert_absent "$LAUNCH_DIR/com.verlintas.custos-$label.plist"
done

if [ "$SKIP_BUILD" = 1 ]; then
  for binary in custos-install custos-monitor custos-executor custos-role; do
    if [ ! -x "$BIN_DIR/$binary" ]; then
      fail "missing prebuilt $BIN_DIR/$binary (build on the host or drop --skip-build)"
    fi
  done
  echo "== using prebuilt binaries in $BIN_DIR"
  pass
else
  run_ok "$CARGO_BIN" build --release --offline -p vp-custos-root --bins
fi

echo "== plan"
"$BIN_DIR/custos-install" plan --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" \
  --role-state-root "$ROLE_ROOT" > "$EVIDENCE/plan.txt" || fail "plan failed"
pass

echo "== install --dry-run"
"$BIN_DIR/custos-install" install --dry-run --source-dir "$BIN_DIR" \
  --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" \
  --role-state-root "$ROLE_ROOT" > "$EVIDENCE/dry-run.out" 2>&1 \
  || fail "dry-run failed"
pass
assert_absent "$ROOT_DIR"
for label in root-monitor root-executor core warden anchor sentinel; do
  assert_absent "$LAUNCH_DIR/com.verlintas.custos-$label.plist"
done

echo "== install --yes"
INSTALL_ATTEMPTED=1
"$BIN_DIR/custos-install" install --yes --source-dir "$BIN_DIR" \
  --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" \
  --role-state-root "$ROLE_ROOT" > "$INSTALL_OUT" 2>&1 \
  || { cat "$INSTALL_OUT"; fail "install failed"; }
INSTALLED=1
pass
INSTALL_ID="$(sed -n 's/^install-id: //p' "$INSTALL_OUT" | head -1)"
EPOCH="$(sed -n 's/^epoch: //p' "$INSTALL_OUT" | head -1)"
TARGET="$(sed -n 's/^selftest-target: //p' "$INSTALL_OUT" | head -1)"
[ -n "$INSTALL_ID" ] || fail "install did not report install-id"
[ -n "$EPOCH" ] || fail "install did not report epoch"
[ -n "$TARGET" ] || fail "install did not report selftest-target"
assert_file "$ROOT_DIR" "root wheel 755"
assert_file "$ROOT_DIR/keys" "root wheel 700"
assert_file "$ROOT_DIR/public" "root wheel 755"
assert_file "$ROOT_DIR/logs" "root wheel 755"
assert_file "$ROLE_ROOT/core" "_custos_core _custos_core 700"
assert_file "$ROOT_DIR/install.json" "root wheel 644"
assert_file "$ROOT_DIR/state/epoch" "root wheel 600"
assert_file "$ROOT_DIR/keys/install.pub" "root wheel 444"
assert_file "$ROOT_DIR/keys/install.seed" "root wheel 400"
assert_file "$ROOT_DIR/keys/core.pub" "root wheel 444"
assert_file "$ROLE_ROOT/core/intent.seed" "_custos_core _custos_core 400"
assert_file "$ROLE_ROOT/warden/intent.seed" "_custos_warden _custos_warden 400"
for label in root-monitor root-executor; do
  assert_file "$LAUNCH_DIR/com.verlintas.custos-$label.plist" "root wheel 644"
  assert_file "$ROOT_DIR/logs/com.verlintas.custos-$label.log" "root wheel 600"
done
for label in core warden anchor sentinel; do
  assert_file "$LAUNCH_DIR/com.verlintas.custos-$label.plist" "root wheel 644"
  assert_file "$ROOT_DIR/logs/com.verlintas.custos-$label.log" "_custos_$label _custos_$label 600"
done
for binary in custos-install custos-monitor custos-executor custos-role; do
  assert_file "$ROOT_DIR/bin/$binary" "root wheel 755"
done
assert_absent "$ROOT_DIR/public/advanced.json"
assert_absent "$ROOT_DIR/public/observations/advanced.json"

if [ -n "$DAEMON_CHALLENGE_PUBKEY" ]; then
  echo "== enroll daemon challenge key"
  [ -f "$DAEMON_CHALLENGE_PUBKEY" ] || fail "daemon challenge public key is missing"
  "$ROOT_DIR/bin/custos-install" enroll-daemon-key --pubkey "$DAEMON_CHALLENGE_PUBKEY" \
    --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" --role-state-root "$ROLE_ROOT" \
    > "$EVIDENCE/daemon-challenge-enrollment.out" 2>&1 \
    || { cat "$EVIDENCE/daemon-challenge-enrollment.out"; fail "daemon challenge key enrollment failed"; }
  assert_file "$ROOT_DIR/public/keys/daemon-challenge.pub" "root wheel 444"
  pass
fi

echo "== install verify before SELFTEST-01"
"$ROOT_DIR/bin/custos-install" verify --root "$ROOT_DIR" \
  --launch-daemons "$LAUNCH_DIR" --role-state-root "$ROLE_ROOT" \
  > "$EVIDENCE/install-verify-before.json" 2>&1 \
  || fail "install verify before selftest failed"
grep -q '"installed": true' "$EVIDENCE/install-verify-before.json" \
  || fail "install verify before selftest did not report installed"
pass

echo "== status before SELFTEST-01"
"$BIN_DIR/custos-executor" status --root "$ROOT_DIR" > "$EVIDENCE/status-before.json" \
  || fail "status before failed"
grep -q '"state": "awaiting_self_test"' "$EVIDENCE/status-before.json" \
  || fail "status before selftest is not awaiting_self_test"
pass

# Key isolation: core cannot read warden's seed, but can read its own.
run_fail sudo -u _custos_core /bin/sh -c "test -r '$ROLE_ROOT/warden/intent.seed'"
run_ok sudo -u _custos_core /bin/sh -c "test -r '$ROLE_ROOT/core/intent.seed'"

# Wait for the monitor's first heartbeat.
MONITOR_JSON="$ROOT_DIR/public/observations/monitor.json"
MONITOR_TRIES=0
while [ ! -e "$MONITOR_JSON" ] && [ "$MONITOR_TRIES" -lt 20 ]; do
  sleep 1
  MONITOR_TRIES=$((MONITOR_TRIES + 1))
done
assert_file "$MONITOR_JSON" "root wheel 644"

for role in core warden anchor sentinel; do
  HEARTBEAT="$ROLE_ROOT/$role/heartbeat.json"
  TRIES=0
  while [ ! -e "$HEARTBEAT" ] && [ "$TRIES" -lt 20 ]; do
    sleep 1
    TRIES=$((TRIES + 1))
  done
  assert_file "$HEARTBEAT" "_custos_$role _custos_$role 600"
done

mkdir -p "$SIGN_ROOT"
chmod 0711 "$SIGN_ROOT"
for role in core warden anchor sentinel; do
  mkdir -p "$SIGN_ROOT/$role"
  chown "_custos_$role:_custos_$role" "$SIGN_ROOT/$role" \
    || fail "chown signing dir for $role failed"
  chmod 0700 "$SIGN_ROOT/$role"
  assert_file "$SIGN_ROOT/$role" "_custos_$role _custos_$role 700"
done

new_intent_id() {
  /usr/bin/uuidgen | tr -d '-' | tr 'A-F' 'a-f'
}

INTENT_ID="$(new_intent_id)"
ZERO_NONCE="$(printf '%064d' 0)"
ZERO_TARGET="$(printf '%064d' 0)"
SIGN_AT="$(date +%s)"

new_nonce() {
  printf '%s%s' \
    "$(/usr/bin/uuidgen | tr -d '-' | tr 'A-F' 'a-f')" \
    "$(/usr/bin/uuidgen | tr -d '-' | tr 'A-F' 'a-f')"
}

sign_role() {
  local role="$1" intent="$2" ttl="$3" target="$4" out="$5" issued="$6" nonce="$7"
  sudo -u "_custos_$role" "$ROOT_DIR/bin/custos-role" sign \
    --role "$role" --action SELFTEST-01 --intent "$intent" \
    --epoch "$EPOCH" --target "$target" --ttl-secs "$ttl" \
    --issued-at "$issued" --nonce "$nonce" \
    --key "$ROLE_ROOT/$role/intent.seed" --out "$out" \
    || fail "sign role $role failed"
}

copy_intent() {
  local source="$1" intent="$2"
  /usr/bin/install -m 0600 "$source" "$ROOT_DIR/intents/$intent.json" \
    || fail "copy intent $intent failed"
}

echo "== sign core+warden"
POSITIVE_NONCE="$(new_nonce)"
sign_role core "$INTENT_ID" 300 "$TARGET" "$SIGN_ROOT/core/intent.json" "$SIGN_AT" "$POSITIVE_NONCE"
sign_role warden "$INTENT_ID" 300 "$TARGET" "$SIGN_ROOT/warden/intent.json" "$SIGN_AT" "$POSITIVE_NONCE"
pass
"$BIN_DIR/custos-role" combine --out "$EVIDENCE/intent.json" \
  "$SIGN_ROOT/core/intent.json" "$SIGN_ROOT/warden/intent.json" > /dev/null \
  || fail "combine failed"
copy_intent "$EVIDENCE/intent.json" "$INTENT_ID"
assert_file "$ROOT_DIR/intents/$INTENT_ID.json" "root wheel 600"

echo "== executor verify"
"$ROOT_DIR/bin/custos-executor" verify --intent "$INTENT_ID" --root "$ROOT_DIR" \
  > "$EVIDENCE/verify.out" 2>&1 || fail "executor verify failed"
grep -q 'signers: core,warden' "$EVIDENCE/verify.out" \
  || fail "executor did not report core,warden signers"
pass

echo "== executor execute"
"$ROOT_DIR/bin/custos-executor" verify --intent "$INTENT_ID" --execute --yes \
  --root "$ROOT_DIR" > "$EVIDENCE/execute.out" 2>&1 \
  || { cat "$EVIDENCE/execute.out"; fail "executor execute failed"; }
pass
assert_file "$ROOT_DIR/receipts/$INTENT_ID.json" "root wheel 600"
assert_file "$ROOT_DIR/audit/audit.jsonl" "root wheel 600"
assert_file "$ROOT_DIR/public/advanced.json" "root wheel 644"

echo "== audit verify"
"$ROOT_DIR/bin/custos-executor" audit-verify --root "$ROOT_DIR" \
  > "$EVIDENCE/audit-verify.out" 2>&1 || fail "audit verify failed"
grep -q 'audit-valid: true' "$EVIDENCE/audit-verify.out" \
  || fail "audit did not report valid"
pass

echo "== install verify after SELFTEST-01"
"$ROOT_DIR/bin/custos-install" verify --root "$ROOT_DIR" \
  --launch-daemons "$LAUNCH_DIR" --role-state-root "$ROLE_ROOT" \
  > "$EVIDENCE/install-verify-after.json" 2>&1 \
  || fail "install verify after selftest failed"
grep -q '"installed": true' "$EVIDENCE/install-verify-after.json" \
  || fail "install verify after selftest did not report installed"
pass

echo "== status after SELFTEST-01"
"$ROOT_DIR/bin/custos-executor" status --root "$ROOT_DIR" > "$EVIDENCE/status-after.json" \
  || fail "status after failed"
grep -q '"state": "installed"' "$EVIDENCE/status-after.json" \
  || fail "status after is not installed"
grep -q '"advanced_marker_valid": true' "$EVIDENCE/status-after.json" \
  || fail "status after does not have a valid marker"
pass

echo "== non-root cannot write marker"
run_fail sudo -u _custos_core /usr/bin/touch "$ROOT_DIR/public/advanced.json"

echo "== negative: replay"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$INTENT_ID" --execute --yes \
  --root "$ROOT_DIR"

# Negative: one vote.
ONE_ID="$(new_intent_id)"
sign_role core "$ONE_ID" 300 "$TARGET" "$SIGN_ROOT/core/one.json" "$SIGN_AT" "$(new_nonce)"
copy_intent "$SIGN_ROOT/core/one.json" "$ONE_ID"
echo "== negative: one vote"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$ONE_ID" --root "$ROOT_DIR"

# Negative: expired.
EXPIRED_ID="$(new_intent_id)"
EXPIRED_AT=$((SIGN_AT - 120))
EXPIRED_NONCE="$(new_nonce)"
sign_role core "$EXPIRED_ID" 60 "$TARGET" "$SIGN_ROOT/core/expired.json" "$EXPIRED_AT" "$EXPIRED_NONCE"
sign_role warden "$EXPIRED_ID" 60 "$TARGET" "$SIGN_ROOT/warden/expired.json" "$EXPIRED_AT" "$EXPIRED_NONCE"
"$BIN_DIR/custos-role" combine --out "$EVIDENCE/expired.json" \
  "$SIGN_ROOT/core/expired.json" "$SIGN_ROOT/warden/expired.json" > /dev/null \
  || fail "combine expired failed"
copy_intent "$EVIDENCE/expired.json" "$EXPIRED_ID"
echo "== negative: expired"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$EXPIRED_ID" --root "$ROOT_DIR"

# Negative: wrong target.
WRONG_TARGET_ID="$(new_intent_id)"
WRONG_TARGET_NONCE="$(new_nonce)"
sign_role core "$WRONG_TARGET_ID" 300 "$ZERO_TARGET" "$SIGN_ROOT/core/wrong-target.json" "$SIGN_AT" "$WRONG_TARGET_NONCE"
sign_role warden "$WRONG_TARGET_ID" 300 "$ZERO_TARGET" "$SIGN_ROOT/warden/wrong-target.json" "$SIGN_AT" "$WRONG_TARGET_NONCE"
"$BIN_DIR/custos-role" combine --out "$EVIDENCE/wrong-target.json" \
  "$SIGN_ROOT/core/wrong-target.json" "$SIGN_ROOT/warden/wrong-target.json" > /dev/null \
  || fail "combine wrong target failed"
copy_intent "$EVIDENCE/wrong-target.json" "$WRONG_TARGET_ID"
echo "== negative: wrong target"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$WRONG_TARGET_ID" --root "$ROOT_DIR"

# Negative: tampered payload (signature no longer matches).
TAMPER_ID="$(new_intent_id)"
TAMPER_NONCE="$(new_nonce)"
sign_role core "$TAMPER_ID" 300 "$TARGET" "$SIGN_ROOT/core/tamper.json" "$SIGN_AT" "$TAMPER_NONCE"
sign_role warden "$TAMPER_ID" 300 "$TARGET" "$SIGN_ROOT/warden/tamper.json" "$SIGN_AT" "$TAMPER_NONCE"
"$BIN_DIR/custos-role" combine --out "$EVIDENCE/tamper-base.json" \
  "$SIGN_ROOT/core/tamper.json" "$SIGN_ROOT/warden/tamper.json" > /dev/null \
  || fail "combine tamper failed"
sed -E "s/\"nonce\"[[:space:]]*:[[:space:]]*\"[0-9a-f]*\"/\"nonce\": \"$ZERO_NONCE\"/" \
  "$EVIDENCE/tamper-base.json" > "$EVIDENCE/tamper.json" \
  || fail "tamper transformation failed"
copy_intent "$EVIDENCE/tamper.json" "$TAMPER_ID"
echo "== negative: tampered payload"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$TAMPER_ID" --root "$ROOT_DIR"

# Negative: wrong-role key (core key claims warden).
WRONG_ROLE_ID="$(new_intent_id)"
WRONG_ROLE_NONCE="$(new_nonce)"
sign_role core "$WRONG_ROLE_ID" 300 "$TARGET" "$SIGN_ROOT/core/wrong-role.json" "$SIGN_AT" "$WRONG_ROLE_NONCE"
sign_role anchor "$WRONG_ROLE_ID" 300 "$TARGET" "$SIGN_ROOT/anchor/wrong-role.json" "$SIGN_AT" "$WRONG_ROLE_NONCE"
sed -E 's/"role"[[:space:]]*:[[:space:]]*"core"/"role": "warden"/' \
  "$SIGN_ROOT/core/wrong-role.json" > "$EVIDENCE/wrong-role-claimed.json" \
  || fail "wrong-role transformation failed"
"$BIN_DIR/custos-role" combine --out "$EVIDENCE/wrong-role.json" \
  "$EVIDENCE/wrong-role-claimed.json" "$SIGN_ROOT/anchor/wrong-role.json" > /dev/null \
  || fail "combine wrong role failed"
copy_intent "$EVIDENCE/wrong-role.json" "$WRONG_ROLE_ID"
echo "== negative: wrong-role key"
run_fail "$ROOT_DIR/bin/custos-executor" verify --intent "$WRONG_ROLE_ID" --root "$ROOT_DIR"

echo "== audit verify after negatives"
run_ok "$ROOT_DIR/bin/custos-executor" audit-verify --root "$ROOT_DIR"

if [ "$KEEP_INSTALLED" = 1 ]; then
  echo "== keep installed for a follow-up L2 (RPR-01) drill"
  INSTALLED=0
  pass
  assert_file "$ROOT_DIR/install.json" "root wheel 644"
  assert_file "$ROOT_DIR/public/advanced.json" "root wheel 644"
  echo "kept-install-root: $ROOT_DIR"
  echo "kept-install-id: $INSTALL_ID"
  echo "kept-epoch: $EPOCH"
  echo "kept-selftest-target: $TARGET"
else
  echo "== uninstall --yes --purge $PURGE_USERS_FLAG"
  "$BIN_DIR/custos-install" uninstall --yes --purge $PURGE_USERS_FLAG \
    --root "$ROOT_DIR" --launch-daemons "$LAUNCH_DIR" \
    --role-state-root "$ROLE_ROOT" > "$EVIDENCE/uninstall.out" 2>&1 \
    || { cat "$EVIDENCE/uninstall.out"; fail "uninstall failed"; }
  INSTALLED=0
  pass
  assert_file "$ROOT_DIR/uninstall-receipt.json" "root wheel 600"
  assert_absent "$ROOT_DIR/install.json"
  assert_absent "$ROOT_DIR/keys"
  assert_absent "$ROOT_DIR/public/advanced.json"
  assert_absent "$ROOT_DIR/public/observations"
  assert_absent "$ROOT_DIR/bin"
  for label in root-monitor root-executor core warden anchor sentinel; do
    assert_absent "$LAUNCH_DIR/com.verlintas.custos-$label.plist"
  done
  for binary in custos-install custos-monitor custos-executor custos-role; do
    assert_absent "$ROOT_DIR/bin/$binary"
  done
  if [ "$PURGE_USERS" = 1 ]; then
    run_fail /usr/bin/dscl . -read /Users/_custos_core
  fi
fi

echo "== PASS: $CHECKS checks"
if [ -e "$SIGN_ROOT" ]; then
  rm -rf "$SIGN_ROOT"
fi
write_summary 0
trap - EXIT
exit 0
