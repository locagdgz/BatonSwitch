#!/usr/bin/env bash
# Measure what BatonSwitch costs, the same way every time (Linux).
#
#   scripts/bench.sh            # build release, then measure
#   scripts/bench.sh --no-build
#
# Prints binary sizes, resting memory (PSS, app + its WebKit children),
# memory with the panel open and after it closes, panel open time, and idle
# CPU over 60 s. Stops any running BatonSwitch first and leaves one running.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "${1:-}" = "--no-build" ] || cargo build --release -q -p batonswitch-cli -p batonswitch-app 2>/dev/null
bin=target/release
app=$bin/batonswitch-app
log=$(mktemp)

size() { awk '{printf "%.2f MB", $1/1048576}' <<<"$(stat -c %s "$1")"; }
echo "binary  batonswitch      $(size $bin/batonswitch)"
echo "binary  batonswitch-app  $(size $app)"

pkill -x batonswitch-app 2>/dev/null || true
sleep 1
BATONSWITCH_DEBUG=1 setsid "$app" >/dev/null 2>"$log" &
sleep 6
pid=$(pgrep -x batonswitch-app)

pss() { # total PSS of the app and its children, in MB
  local t=0 v
  for p in $pid $(pgrep -P "$pid"); do
    v=$(awk '/^Pss:/{print $2}' "/proc/$p/smaps_rollup" 2>/dev/null || echo 0)
    t=$((t + ${v:-0}))
  done
  echo $((t / 1024))
}
ticks() {
  local t=0
  for p in $pid $(pgrep -P "$pid"); do
    t=$((t + $(awk '{print $14+$15}' "/proc/$p/stat" 2>/dev/null || echo 0)))
  done
  echo $t
}

echo "memory  resting           $(pss) MB"
for _ in 1 2 3; do
  timeout 10 "$app" --show; sleep 1.5; open=$(pss)
  timeout 10 "$app" --toggle; sleep 2.5
done
echo "memory  panel open        $open MB"
echo "memory  after closing     $(pss) MB"
echo "panel   open time         $(grep -o 'panel open in [0-9]* ms' "$log" | tail -3 | awk '{s+=$4} END {printf "%d ms (avg of last 3)", s/NR}')"

t0=$(ticks); sleep 60; t1=$(ticks)
echo "cpu     idle over 60 s    $(echo "scale=2; ($t1-$t0)*100/(60*$(getconf CLK_TCK))" | bc)% of one core"
rm -f "$log"
