#!/usr/bin/env sh
# Validate an llvm-cov text report and print `covered lines`.
#
#   scripts/coverage-parse.sh REPORT
#
# The TOTAL row must exist exactly once and carry numeric `Lines` and
# `Missed Lines` fields with a positive total. A truncated or zeroed row is
# rejected instead of being read as full coverage.
set -eu

[ "$#" -eq 1 ] || {
    echo "coverage-parse: usage: coverage-parse.sh REPORT" >&2
    exit 2
}
report=$1
[ -f "$report" ] || {
    echo "coverage-parse: report \`$report\` does not exist" >&2
    exit 1
}
rows=$(awk '$1 == "TOTAL"' "$report")
[ -n "$rows" ] || {
    echo "coverage-parse: report has no TOTAL row" >&2
    exit 1
}
count=$(printf '%s\n' "$rows" | wc -l | tr -d ' ')
[ "$count" -eq 1 ] || {
    echo "coverage-parse: report has $count TOTAL rows" >&2
    exit 1
}
lines=$(printf '%s\n' "$rows" | awk '{ print $8 }')
missed=$(printf '%s\n' "$rows" | awk '{ print $9 }')
for name in lines missed; do
    eval "value=\$$name"
    case "$value" in
        '' | *[!0-9]*)
            echo "coverage-parse: TOTAL $name is missing or not numeric (\`$value\`)" >&2
            exit 1
            ;;
    esac
done
[ "$lines" -gt 0 ] || {
    echo "coverage-parse: TOTAL lines is zero" >&2
    exit 1
}
[ "$missed" -le "$lines" ] || {
    echo "coverage-parse: TOTAL missed lines ($missed) exceed total lines ($lines)" >&2
    exit 1
}
echo "$((lines - missed)) $lines"
