#!/usr/bin/env sh
# Exact percentage gate for the coverage report.
#
#   scripts/coverage-gate.sh COVERED TOTAL THRESHOLD
#
# Exit 0 when COVERED/TOTAL reaches THRESHOLD percent, 1 when it does not, and
# 2 for invalid input. The comparison multiplies the integer counts, so a
# result that rounds up to the threshold on display is still rejected.
set -eu

[ "$#" -eq 3 ] || {
    echo "coverage-gate: usage: coverage-gate.sh COVERED TOTAL THRESHOLD" >&2
    exit 2
}
covered=$1
total=$2
threshold=$3
for name in covered total threshold; do
    eval "value=\$$name"
    case "$value" in
        '' | *[!0-9]*)
            echo "coverage-gate: $name must be a non-negative integer, got \`$value\`" >&2
            exit 2
            ;;
    esac
done
for name in covered total threshold; do
    eval "value=\$$name"
    case "$value" in
        0) ;;
        0*)
            echo "coverage-gate: $name must be written as a canonical decimal, got \`$value\`" >&2
            exit 2
            ;;
    esac
done
[ "$total" -gt 0 ] || {
    echo "coverage-gate: total must be positive" >&2
    exit 2
}
[ "$covered" -le "$total" ] || {
    echo "coverage-gate: covered ($covered) exceeds total ($total)" >&2
    exit 2
}
[ "$threshold" -le 100 ] || {
    echo "coverage-gate: threshold must be at most 100, got $threshold" >&2
    exit 2
}

if [ $((covered * 100)) -ge $((threshold * total)) ]; then
    echo "coverage-gate: $covered/$total reaches ${threshold}% exactly"
    exit 0
fi
echo "coverage-gate: $covered/$total is below ${threshold}%" >&2
exit 1
