#!/usr/bin/env sh
# Executable acceptance carrier for TC-209/AC-126 clipped PutImage on a shaped
# window.
#
# Runs the probe against the checked-out product, then proves it discriminates
# with a negative control: the "a fully clipped repeat changes nothing"
# assertion is flipped inside a disposable worktree, so the mutated probe must
# fail.  The tested checkout is never modified.
#
# Usage: tests/acceptance/shaped-put-image-clipping/run.sh
set -eu
cd "$(dirname "$0")/../../.."
cd "$(git rev-parse --show-toplevel)"

PROBE_TEST=shaped_put_image_clipping
TESTED_SHA=$(git rev-parse HEAD)
echo "== tested revision: $TESTED_SHA =="
cargo build --quiet --offline --workspace
echo "libxserver.so sha256: $(sha256sum target/debug/libxserver.so | cut -d' ' -f1)"

echo
echo "== 1. original probe (must pass) =="
timeout 600 cargo test --offline -p acceptance --test "$PROBE_TEST" -- --nocapture --test-threads=1

echo
echo "== 2. negative control (mutated probe must fail) =="
PROBE_ROOT=$(mktemp -d)
CONTROL_LOG=$(mktemp)
cleanup() {
    git worktree remove --force "$PROBE_ROOT/probe" >/dev/null 2>&1 || true
    rm -rf "$PROBE_ROOT" "$CONTROL_LOG"
}
trap cleanup EXIT
git worktree add --detach "$PROBE_ROOT/probe" "$TESTED_SHA" >/dev/null
python3 - "$PROBE_ROOT/probe" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1]) / "crates/acceptance/tests/shaped_put_image_clipping.rs"
source = path.read_text()
old = "assert_no_frame(&mut server);"
new = "let (_frame_damage, _token) = next_frame(&mut server); // NEGATIVE CONTROL"
assert source.count(old) == 1, "assert_no_frame call not unique"
path.write_text(source.replace(old, new, 1))
print("control: flipped the fully-clipped-write assertion in a disposable worktree")
PY
(
    cd "$PROBE_ROOT/probe"
    set +e
    timeout 600 cargo test --offline -p acceptance --test "$PROBE_TEST" -- --nocapture --test-threads=1 \
        >"$CONTROL_LOG" 2>&1
    STATUS=$?
    set -e
    echo "--- control run (tail) ---"
    tail -15 "$CONTROL_LOG"
    echo "--- control exit: $STATUS ---"
    if [ "$STATUS" -eq 0 ]; then
        echo "CONTROL DID NOT FAIL: the probe has no discriminating power for shaped PutImage clipping"
        exit 1
    fi
    echo "CONTROL FAILED AS EXPECTED: the probe rejects a broken fully-clipped-write contract"
)

echo
echo "== 3. tested checkout untouched; product binary re-verified =="
sha256sum target/debug/libxserver.so
