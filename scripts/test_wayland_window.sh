#!/usr/bin/env bash
# Run inside Xvfb. Weston provides a real wl_shm consumer and virtual input seat.
set -euo pipefail
source "$(dirname "$0")/linux_window_process.sh"
root="$(mktemp -d)"
export HOME="$root" XDG_RUNTIME_DIR="$root" XDG_CONFIG_HOME="$root/config"
export XDG_CACHE_HOME="$root/cache" XDG_DATA_HOME="$root/data"
export RUST_LOG=warn,gpui::platform::linux::wayland=info
export APPIMAGE_EXTRACT_AND_RUN=1
unset KOSH_RENDERER WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS LIBGL_ALWAYS_SOFTWARE
mkdir -p "$XDG_CONFIG_HOME/kosh"
printf '{"auto_check_updates":false}\n' > "$XDG_CONFIG_HOME/kosh/preferences.json"
cleanup() {
    stop_window
    kill "$compositor" 2>/dev/null || true
    wait "$compositor" 2>/dev/null || true
    rm -rf "$root"
}
weston --backend=x11-backend.so --use-pixman --shell=kiosk-shell.so \
    --no-config --width=1280 --height=800 --socket=kosh-test --idle-time=0 \
    --log="$root/weston.log" &
compositor=$!
trap cleanup EXIT
for _ in {1..100}; do
    [[ -S "$root/kosh-test" ]] && break
    sleep 0.1
done
[[ -S "$root/kosh-test" ]] || { cat "$root/weston.log"; exit 1; }
# Do not allow fallback to the outer X server.
start_window "$root/app.log" env -u DISPLAY WAYLAND_DISPLAY=kosh-test "$1"
window=
for id in $(xdotool search --onlyvisible --name '.*'); do
    if xdotool getwindowgeometry --shell "$id" | grep -qx 'WIDTH=1280'; then
        window="$id"
        break
    fi
done
[[ -n "$window" ]] || { cat "$root/weston.log"; exit 1; }
xdotool windowfocus --sync "$window"
xdotool mousemove --window "$window" 600 340
for _ in {1..60}; do
    kill -0 "$pid" || { tail -c 8192 "$root/app.log"; exit 1; }
    import -silent -window "$window" "$root/start.png"
    colors=$(convert "$root/start.png" -gravity center -crop '80%x80%+0+0' +repage -format '%k' info:)
    if (( colors >= 64 )); then break; fi
    sleep 0.25
done
(( colors >= 64 )) || { tail -c 8192 "$root/app.log"; exit 1; }
grep 'Using the Wayland software renderer' "$root/app.log"
# A fresh profile opens the SQLite sample directly. Open the activity
# menu explicitly before testing dismissal and the marketplace shortcuts.
for key in ctrl+9 Down Right Escape ctrl+alt+m e t r Escape ctrl+alt+c Escape; do
    xdotool key --clearmodifiers --delay 120 "$key"
    for _ in {1..15}; do
        sleep .3
        kill -0 "$pid"
        import -silent -window "$window" "$root/next.png"
        rc=0
        changed=$(compare -fuzz 5% -metric AE "$root/start.png" "$root/next.png" null: 2>&1) || rc=$?
        (( rc <= 1 )) || { echo "$changed"; exit 1; }
        if awk -v n="$changed" 'BEGIN {exit !(n+0 >= 1500)}'; then break; fi
    done
    echo "$key changed $changed pixels"
    awk -v n="$changed" 'BEGIN {exit !(n+0 >= 1500)}'
    mv "$root/next.png" "$root/start.png"
done
