#!/bin/sh
# Keep llms.txt honest about the binary and about its own links.
#
# Two assertions, both of which have drifted before:
#   1. every leaf subcommand reported by `olor --help` is named in llms.txt as a
#      whole token, `olor <family> [<group>] <verb>`, so a new verb cannot ship
#      undocumented and a renamed one cannot hide behind a prefix;
#   2. every relative link in llms.txt resolves to an existing file.
#
# The command families in llms.txt may be grouped, but the subcommand names may
# not: the check matches the full command path, which is why a renamed or
# removed verb fails here instead of silently rotting the index.
#
# Usage: sh scripts/check-llms.sh   (or `make llms-check`)
#   OLOR_BIN=/path/to/olor overrides binary discovery.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
doc="$root/llms.txt"

# This gate shells out to `--help` about 50 times; keep the telemetry log clean
# unless the caller asked for telemetry explicitly.
OLOR_TELEMETRY=${OLOR_TELEMETRY:-0}
export OLOR_TELEMETRY

if [ ! -f "$doc" ]; then
  echo "llms-check: FAIL missing $doc" >&2
  exit 1
fi

# Binary under test: explicit override, then a local build, then PATH.
bin=${OLOR_BIN:-}
if [ -z "$bin" ]; then
  for candidate in "$root/target/debug/olor" "$root/target/release/olor"; do
    if [ -x "$candidate" ]; then
      bin=$candidate
      break
    fi
  done
fi
if [ -z "$bin" ] && command -v olor >/dev/null 2>&1; then
  bin=olor
fi
if [ -z "$bin" ]; then
  echo "llms-check: FAIL no olor binary found (run 'make build' or set OLOR_BIN)" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM

# Print the leaf command paths, one full path per line (e.g. `stage depends add`).
# The path lives in this frame's positional parameters, not in a variable: plain
# POSIX sh has no `local`, so a shared variable would be clobbered by a child
# frame. The `for` list is expanded once, before any recursion.
walk() {
  names=$("$bin" "$@" --help 2>/dev/null | awk '
    /^Commands:/          { inside = 1; next }
    /^[A-Za-z][A-Za-z]*:/ { inside = 0 }
    inside && /^  [A-Za-z0-9_-]/ { print $1 }')
  if [ -z "$names" ]; then
    [ "$#" -gt 0 ] && printf '%s\n' "$*"
    return 0
  fi
  for kid in $names; do
    walk "$@" "$kid"
  done
}

walk >"$work/leaves"

if [ ! -s "$work/leaves" ]; then
  echo "llms-check: FAIL '$bin --help' reported no subcommands" >&2
  exit 1
fi

# A command path must appear as a whole token: `olor stage recover` must not be
# satisfied by `olor stage recover-fenced`. Split into two greps instead of one
# ERE so `$` is unambiguously an anchor.
names_command() {
  leaf=$1
  grep -E -q "(^|[^-a-z0-9])olor $leaf[^-a-z0-9]" "$doc" </dev/null ||
    grep -E -q "(^|[^-a-z0-9])olor $leaf$" "$doc" </dev/null
}

status=0
missing=$work/missing
: >"$missing"
total=0
while IFS= read -r leaf; do
  total=$((total + 1))
  if ! names_command "$leaf"; then
    echo "$leaf" >>"$missing"
  fi
done <"$work/leaves"

if [ -s "$missing" ]; then
  status=1
  echo "llms-check: FAIL $doc is missing subcommands reported by '$bin --help':" >&2
  while IFS= read -r leaf; do
    echo "  - olor $leaf" >&2
  done <"$missing"
fi

# Every relative link must resolve to an existing file relative to the repo root.
# Anchors and absolute URLs are not file links and are skipped.
grep -o '](\([^)]*\))' "$doc" </dev/null 2>/dev/null |
  sed -e 's/^](//' -e 's/)$//' >"$work/links" || true

: >"$work/badlinks"
link_total=0
while IFS= read -r target; do
  [ -n "$target" ] || continue
  case "$target" in
    \#* | *://* | mailto:*) continue ;;
  esac
  link_total=$((link_total + 1))
  path=${target%%#*}
  case "$path" in
    ./*) path=${path#./} ;;
  esac
  if [ ! -f "$root/$path" ]; then
    echo "  - $target" >>"$work/badlinks"
  fi
done <"$work/links"

if [ -s "$work/badlinks" ]; then
  status=1
  echo "llms-check: FAIL $doc links to files that do not exist:" >&2
  cat "$work/badlinks" >&2
fi

if [ "$status" -ne 0 ]; then
  exit 1
fi

echo "llms-check: ok ($total subcommands, $link_total links)"
