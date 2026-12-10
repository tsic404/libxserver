#!/usr/bin/env sh
# Reproducible unit-test line coverage and threshold gate.
#
# Execution set: only in-process unit tests. Carriers that touch a real
# external facility are marked `#[ignore = "integration: ..."]` in source and
# run by `cargo test -- --ignored` and the C-host/UAT runners:
#   - real SysV shared memory, the independent pixman oracle process,
#     the C host over the installed library, a real XCB client process.
#
# Denominator: production lines in `xserver-core`, `xserver-wire`,
# `xserver-abi` and `xcbproto-gen`. Excluded by path:
#   - `crates/acceptance/`            test driver, fixtures and harness
#   - `crates/*/tests/`               test sources
#   - `crates/*/src/**/tests.rs`      relocated unit-test modules
#   - `crates/*/src/generated/`       emitted by xcbproto-gen from xcb-proto
#   - `vendor/`                       upstream xcb-proto input
#
# Usage: scripts/coverage.sh [--threshold N]     (default 80)
set -eu
cd "$(dirname "$0")/.."

threshold=80
while [ "$#" -gt 0 ]; do
    case "$1" in
        --threshold)
            [ "$#" -ge 2 ] || { echo "coverage: --threshold needs a value" >&2; exit 2; }
            threshold=$2
            shift 2
            ;;
        --threshold=*)
            threshold=${1#*=}
            shift
            ;;
        *)
            echo "coverage: unknown argument \`$1\`" >&2
            exit 2
            ;;
    esac
done

# Reject a malformed threshold before spending a full instrumented run on it.
case "$threshold" in
    '' | *[!0-9]*)
        echo "coverage: threshold must be a non-negative integer, got \`$threshold\`" >&2
        exit 2
        ;;
esac

# Canonical decimal only: shell arithmetic reads `0100` as octal 64, so a
# leading zero would pass the checks above and silently lower the threshold.
case "$threshold" in
    0) ;;
    0*)
        echo "coverage: threshold must be written as a canonical decimal, got \`$threshold\`" >&2
        exit 2
        ;;
esac
[ "$threshold" -le 100 ] || {
    echo "coverage: threshold must be at most 100, got $threshold" >&2
    exit 2
}

profile_dir=target/coverage
report=$profile_dir/report.txt
summary=$profile_dir/summary.txt
ignore='(^|/)(crates/acceptance|crates/[^/]+/tests|vendor|target)/|/generated/|(^|/)crates/[^/]+/src/([^/]+/)?tests\.rs$'

sysroot=$(rustc --print sysroot)
host=$(rustc -vV | sed -n 's/^host: //p')
llvm_bin=$sysroot/lib/rustlib/$host/bin
if [ -x "$llvm_bin/llvm-profdata" ] && [ -x "$llvm_bin/llvm-cov" ]; then
    profdata=$llvm_bin/llvm-profdata
    cov=$llvm_bin/llvm-cov
else
    profdata=$(command -v llvm-profdata || true)
    cov=$(command -v llvm-cov || true)
fi
[ -n "$profdata" ] && [ -n "$cov" ] || {
    echo "coverage: llvm-profdata and llvm-cov are required (rustup component add llvm-tools-preview)" >&2
    exit 2
}

rm -rf "$profile_dir"
mkdir -p "$profile_dir"

echo "== instrumented unit-test run =="
# `XSV_UNIT_COVERAGE` makes `shm_wire::Segment::create` fail, so a carrier that
# reaches real SysV shared memory cannot leak integration hits into this run.
XSV_UNIT_COVERAGE=1 \
CARGO_INCREMENTAL=0 \
RUSTFLAGS="-C instrument-coverage" \
LLVM_PROFILE_FILE="$PWD/$profile_dir/%p-%m.profraw" \
    cargo test --workspace --offline --locked

profiles=$(find "$profile_dir" -name '*.profraw')
[ -n "$profiles" ] || { echo "coverage: the instrumented run wrote no profiles" >&2; exit 1; }
# shellcheck disable=SC2086
"$profdata" merge -sparse $profiles -o "$profile_dir/merged.profdata"

objects=''
for binary in $(find target/debug -type f -executable); do
    objects="$objects -object $binary"
done
[ -n "$objects" ] || { echo "coverage: no test binaries found" >&2; exit 1; }

# shellcheck disable=SC2086
"$cov" report --instr-profile "$profile_dir/merged.profdata" $objects \
    --ignore-filename-regex="$ignore" > "$report"

set -- $(scripts/coverage-parse.sh "$report")
covered=$1
lines=$2

{
    echo "unit line coverage: $covered/$lines ($(awk -v c="$covered" -v t="$lines" 'BEGIN { printf "%.4f", 100 * c / t }')%), threshold ${threshold}%"
    echo "command: XSV_UNIT_COVERAGE=1 CARGO_INCREMENTAL=0 \\"
    echo "         RUSTFLAGS=\"-C instrument-coverage\" \\"
    echo "         LLVM_PROFILE_FILE=target/coverage/%p-%m.profraw \\"
    echo "         cargo test --workspace --offline --locked"
    echo "excluded: $ignore"
} | tee "$summary"
echo "report: $report"

scripts/coverage-gate.sh "$covered" "$lines" "$threshold"
