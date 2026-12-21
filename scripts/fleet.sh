#!/bin/sh
set -eu

n="${1:-}"
src="${2:-tests/replay/synthetic-1080ti.jsonl}"

case "$n" in
  [1-6]) ;;
  *) echo "usage: fleet.sh N [recording], N from 1 to 6" >&2; exit 2 ;;
esac

awk -v n="$n" '
/"kind":"gpu"/ && /"gpu":1,"pci_bus":"/ {
  for (k = 1; k <= n; k++) {
    line = $0
    sub(/"gpu":1,"pci_bus":"[^"]*"/, sprintf("\"gpu\":%d,\"pci_bus\":\"0000:%02x:00.0\"", k, k), line)
    print line
  }
  next
}
/"kind":"gpu"/ { next }
{ print }
' "$src"
