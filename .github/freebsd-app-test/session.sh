#!/bin/sh
# Runs a command as an ordinary user on a virtual X server with a window manager.
# Usage: session.sh OUTPUT-FOLDER COMMAND [ARGUMENT...]
set -u
out=$1
shift
export DISPLAY=:99 LANG=C.UTF-8 LC_ALL=C.UTF-8 PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
export RUST_LOG="warn,vectorcraft=info,vectorcraft_ui_egui=debug,craft_platform=debug,eframe=info,egui_wgpu=info"
export XDG_RUNTIME_DIR="$HOME/runtime"
unset WAYLAND_DISPLAY
mkdir -p "$XDG_RUNTIME_DIR" "$out"
chmod 700 "$XDG_RUNTIME_DIR"
Xvfb :99 -screen 0 1600x1000x24 -nolisten tcp > "$out/xvfb.log" 2>&1 &
server=$!
i=0
until xwininfo -root > /dev/null 2>&1; do
  i=$((i + 1))
  if [ "$i" -ge 120 ]; then
    echo "FAIL session | the X server starts | $(cat "$out/xvfb.log")"
    exit 1
  fi
  sleep 1
done
openbox > "$out/openbox.log" 2>&1 &
sleep 2
"$@"
status=$?
kill "$server"
exit "$status"
