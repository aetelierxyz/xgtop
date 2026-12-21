#!/bin/sh
set -eu

secs="${BUDGET_SECS:-60}"
bin="${XGTOP:-xgtop}"
cols="${BUDGET_COLS:-80}"
rows="${BUDGET_ROWS:-26}"

command -v script >/dev/null || { echo "budget.sh: needs script from util-linux" >&2; exit 2; }

sleep $((secs + 30)) | script -qfec "stty cols $cols rows $rows; exec $bin $*" /dev/null >/dev/null &
runner=$!

pid=""
for _ in 1 2 3 4 5 6 7 8 9 10; do
  sleep 1
  pid=$(pgrep -n -x -P "$runner" xgtop || true)
  [ -n "$pid" ] && break
done
[ -n "$pid" ] || { echo "budget.sh: xgtop did not start" >&2; kill "$runner" 2>/dev/null || true; exit 1; }

sleep 3
ticks() { sed 's/.*) //' "/proc/$pid/stat" | awk '{print $12 + $13}'; }
t0=$(ticks)
sleep "$secs"
t1=$(ticks)
rss=$(awk '/^VmRSS:/{print $2}' "/proc/$pid/status")
hwm=$(awk '/^VmHWM:/{print $2}' "/proc/$pid/status")
threads=$(awk '/^Threads:/{print $2}' "/proc/$pid/status")
hz=$(getconf CLK_TCK)

kill -TERM "$pid" 2>/dev/null || true
wait "$runner" 2>/dev/null || true

cpu=$(awk -v d=$((t1 - t0)) -v hz="$hz" -v s="$secs" 'BEGIN { printf "%.2f", 100 * d / hz / s }')
rss_mib=$(awk -v k="$rss" 'BEGIN { printf "%.1f", k / 1024 }')
hwm_mib=$(awk -v k="$hwm" 'BEGIN { printf "%.1f", k / 1024 }')

echo "cpu      ${cpu} % of one core over ${secs} s"
echo "rss      ${rss_mib} MiB, peak ${hwm_mib} MiB"
echo "threads  ${threads}"

fail=0
if [ -n "${MAX_CPU:-}" ] && awk -v a="$cpu" -v b="$MAX_CPU" 'BEGIN { exit !(a > b) }'; then
  echo "budget.sh: cpu ${cpu} % over ${MAX_CPU} %" >&2
  fail=1
fi
if [ -n "${MAX_RSS_MIB:-}" ] && awk -v a="$hwm_mib" -v b="$MAX_RSS_MIB" 'BEGIN { exit !(a > b) }'; then
  echo "budget.sh: rss ${hwm_mib} MiB over ${MAX_RSS_MIB} MiB" >&2
  fail=1
fi
exit "$fail"
