#!/usr/bin/env bash
# Run inside an isolated Xvfb display. Reject an empty application window.
set -euo pipefail
source "$(dirname "$0")/linux_window_process.sh"
export HOME
HOME="$(mktemp -d "${RUNNER_TEMP:-/tmp}/kosh-window-XXXXXXXX")"
export XDG_CONFIG_HOME="$HOME/config"
export XDG_CACHE_HOME="$HOME/cache"
export XDG_DATA_HOME="$HOME/data"
unset WAYLAND_DISPLAY
export RUST_LOG=warn,gpui::platform::linux::x11=info
export APPIMAGE_EXTRACT_AND_RUN=1
export XDG_RUNTIME_DIR="$HOME/run"
mkdir -p "$XDG_CONFIG_HOME/kosh"
mkdir -m 700 "$XDG_RUNTIME_DIR"
printf '{"auto_check_updates":false}\n' > "$XDG_CONFIG_HOME/kosh/preferences.json"
# A saved, offline network profile exercises the session controls without a server.
cat > "$XDG_CONFIG_HOME/kosh/connections.json" <<'JSON'
[{"id":"78fd9b4b-3406-4e8c-a5a2-520246670bb7","name":"Inventory","engine":{"kind":"MySql"},"host":"127.0.0.1","port":3306,"database":"inventory","username":"reader","tls_mode":"Prefer","read_only":true,"environment":"Local","max_rows_per_page":150,"query_timeout_secs":20,"options":{}}]
JSON
start_window "$HOME/launch.log" "$1"
trap 'stop_window; tail -c 8192 "$HOME/launch.log"; rm -rf "$HOME"' EXIT
# Capture only the isolated fixture in CI. Compare each result to the preceding
# state so a live window with an unresponsive keyboard cannot pass.
exercise_keyboard() {
    local output="$1" previous="" name key pixels rc
    mkdir -p "$output"
    xdotool windowfocus --sync "$window"
    xdotool windowsize --sync "$window" 720 480
    xdotool mousemove 1000 720
    sleep 1
    for name in layout workspace drivers extensions themes registry closed sessions profile select-edit edit limit saved; do
        case "$name" in
            layout) key="" ;;
            workspace|closed) key=Escape ;;
            drivers) key=ctrl+alt+m ;;
            extensions) key=e ;;
            themes) key=t ;;
            registry) key=r ;;
            sessions) key=ctrl+alt+c ;;
            profile) key=Return ;;
            # A selection change must render before Return opens the form.
            # Otherwise a slow renderer can be captured between the two keys.
            select-edit) key=Down ;;
            edit) key=Return ;;
            limit)
                # Start at Name. Move past Database, Host, Port, Username,
                # Password, Environment and TLS to the read-only switch.
                xdotool key --clearmodifiers --delay 160 Tab Tab Tab Tab Tab Tab Tab Tab
                # Toggle once in this offline fixture and check the saved value.
                xdotool key --clearmodifiers --delay 160 space Tab Right
                key=Left
                ;;
            saved) key=shift+Return ;;
        esac
        if [[ -n "$key" ]]; then
            xdotool key --clearmodifiers --delay 120 "$key"
            # Allow the focus ring to scroll the form into view.
            if [[ "$name" == limit ]]; then sleep 1; fi
        fi
        for _ in {1..15}; do
            sleep 0.3
            kill -0 "$pid"
            import -silent -window "$window" "$output/$name.png"
            if [[ -z "$previous" ]]; then break; fi
            rc=0
            pixels="$(compare -fuzz 5% -metric AE "$previous" "$output/$name.png" null: 2>&1)" || rc=$?
            if (( rc > 1 )); then echo "$pixels" >&2; exit "$rc"; fi
            if awk -v n="$pixels" 'BEGIN { exit !(n+0 >= 1500) }'; then break; fi
        done
        if [[ -n "$previous" ]]; then
            echo "$name changed $pixels pixels"
            if ! awk -v n="$pixels" 'BEGIN { exit !(n+0 >= 1500) }'; then
                echo "No visible response to $key" >&2
                exit 1
            fi
        fi
        previous="$output/$name.png"
    done
    grep -Eq '"server_connection_limit"[[:space:]]*:[[:space:]]*"1"' "$XDG_CONFIG_HOME/kosh/connections.json"
    grep -Eq '"read_only"[[:space:]]*:[[:space:]]*false' "$XDG_CONFIG_HOME/kosh/connections.json"
    test ! -e "$XDG_CONFIG_HOME/kosh/history.json" || ! grep -q 'Inventory' "$XDG_CONFIG_HOME/kosh/history.json"
}

for _ in {1..30}; do
    kill -0 "$pid"
    window="$(xdotool search --onlyvisible --name '^Kosh$' 2>/dev/null | head -1 || true)"
    if [[ -n "$window" ]]; then
        import -silent -window "$window" "$HOME/window.png"
        # Ignore the frame and inspect the interior. A flat background cannot pass.
        colors="$(convert "$HOME/window.png" -gravity center -crop '80%x80%+0+0' +repage -format '%k' info:)"
        if [[ "$colors" != "${last_colors:-}" ]]; then
            echo "Window $window has $colors colors"
            last_colors="$colors"
        fi
        if (( colors >= 64 )); then
            echo "Rendered Kosh window ($colors distinct colors)"
            case "${KOSH_RENDERER:-}" in
                ""|auto|software) grep -q 'Using the X11 software renderer' "$HOME/launch.log" ;;
                vulkan) grep -q 'Using the Vulkan renderer' "$HOME/launch.log" ;;
            esac
            if [[ -n "${KOSH_UI_CAPTURE_DIR:-}" ]]; then
                mkdir -p "$KOSH_UI_CAPTURE_DIR"
                cp "$HOME/window.png" "$KOSH_UI_CAPTURE_DIR/startup.png"
                exercise_keyboard "$KOSH_UI_CAPTURE_DIR"
            fi
            if [[ "${KOSH_RENDERER:-auto}" == auto ]]; then
                # XKillClient severs just this fixture's server connection.
                xdotool windowkill "$window"
                for _ in {1..100}; do
                    kill -0 "$pid" 2>/dev/null || break
                    sleep 0.1
                done
                if kill -0 "$pid" 2>/dev/null; then
                    echo "Process still running after X11 disconnect" >&2
                    exit 1
                fi
                wait "$pid"
                grep -q 'X11 display disconnected' "$HOME/launch.log"
            fi
            exit 0
        fi
    fi
    sleep 1
done
if [[ -n "${KOSH_UI_CAPTURE_DIR:-}" && -f "$HOME/window.png" ]]; then
    mkdir -p "$KOSH_UI_CAPTURE_DIR"
    cp "$HOME/window.png" "$KOSH_UI_CAPTURE_DIR/failed-startup.png"
fi
xdotool search --onlyvisible --name . getwindowname %@ || true
echo "Kosh did not render a populated window" >&2
exit 1
