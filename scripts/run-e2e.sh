#!/usr/bin/env bash
# The end-to-end tests (e2e/, rust/crates/aide-e2e), each one once: those
# rewritten in Rust (工单 #320 S4) from the Rust program, the others from Go's.
#   scripts/run-e2e.sh list <dir>                       their names
#   scripts/run-e2e.sh run <dir> <pattern> <timeout> …  those of a -run pattern
# <dir> holds both test programs, aide-e2e and e2e.test (.exe on Windows),
# and the programs under test; what follows the timeout goes to both.
set -euo pipefail
usage="usage: run-e2e.sh list <dir> | run <dir> <pattern> <timeout> [flag…]"
what="${1:?$usage}" dir="$(cd "${2:?$usage}" && pwd)"
exe=""
if [ -f "$dir/aide-e2e.exe" ]; then exe=.exe; fi
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root/e2e" # as go test runs its tests; the Rust ones find their way
in_rust=$("$dir/aide-e2e$exe" -list '^Test' | tr -d '\r')
case "$what" in
  list)
    { echo "$in_rust"; "$dir/e2e.test$exe" -test.list '^Test' | tr -d '\r'; } | grep '^Test' | sort -u
    ;;
  run)
    pattern="${3:?$usage}" timeout="${4:?$usage}"
    shift 4
    ok=0
    "$dir/aide-e2e$exe" -test.v -test.run "$pattern" -test.timeout "$timeout" "$@" || ok=1
    "$dir/e2e.test$exe" -test.v -test.run "$pattern" -test.timeout "$timeout" \
      -test.skip "^($(paste -sd '|' <<<"$in_rust"))\$" -test.count=1 "$@" || ok=1
    exit $ok
    ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
