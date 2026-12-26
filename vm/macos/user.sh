#!/usr/bin/env bash
# Plays the user of the device check on a Mac that nobody sits at: moves the mouse whenever the check asks for it.
# The first argument is the file with what the check says. The mouse is moved by another program, so without the mark.
set -euo pipefail
said=$1

# From the first number, in as many steps as the second one says, 20 ms apart.
move() {
  osascript -l JavaScript - "$1" "$2" <<'JS'
ObjC.import('CoreGraphics')
function run([start, steps]) {
  for (let step = 0; step < Number(steps); step++) {
    const at = { x: Number(start) + step * 5, y: Number(start) + step * 3 }
    const event = $.CGEventCreateMouseEvent(null, 5, at, 0)
    $.CGEventPost(0, event)
    delay(0.02)
  }
}
JS
}

wait_for() {
  for _ in $(seq 6000); do
    grep -q "$1" "$said" && return
    sleep 0.1
  done
  echo "the check never said: $1" >&2
  exit 1
}

wait_for 'wrongly taken for the user'
sleep 1
move 200 10
for round in 1 2 3; do
  wait_for "^blue $round"
  move 300 25
done
