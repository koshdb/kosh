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
if [[ ${2:-} == restored ]]; then
    # A restored table renders inside its dock before the first interaction.
    # The SQL document is a sibling in the same workspace, not a dock tab.
    cat > "$XDG_CONFIG_HOME/kosh/console_tabs.json" <<'JSON'
{"active_idx":0,"tabs":[
  {"id":"061107cf-a17a-4f88-9e44-d89bf83859c4","title":"Orders","engine":{"kind":"MySql"},
   "connection_id":"78fd9b4b-3406-4e8c-a5a2-520246670bb7","database_name":"inventory",
   "table_context":["78fd9b4b-3406-4e8c-a5a2-520246670bb7","inventory","orders"],
   "view":{"browser":true,"pages":true,"size":100}},
  {"id":"e00bd699-1389-4090-90ac-222205a9c6d2","title":"Query","engine":{"kind":"MySql"},
   "connection_id":"78fd9b4b-3406-4e8c-a5a2-520246670bb7","sql":"SELECT 1","saved_snapshot":"SELECT 1"},
  {"id":"ab99422a-3846-4423-a46e-8c9a1364c114","title":"Draft","engine":{"kind":"MySql"},
   "connection_id":"78fd9b4b-3406-4e8c-a5a2-520246670bb7","sql":"SELECT 42","minimized":true}
]}
JSON
fi
start_window "$HOME/launch.log" "$1"
trap 'stop_window; tail -c 8192 "$HOME/launch.log"; rm -rf "$HOME"' EXIT
# Capture only the isolated fixture in CI. Compare each result to the preceding
# state so a live window with an unresponsive keyboard cannot pass.
exercise_keyboard() {
    local output="$1" previous="" name key pixels rc
    local frames=(layout workspace activities activity-next activity-mcp activity-back drivers extensions themes registry closed sessions profile select-edit edit limit saved)
    if [[ ${2:-} == restored ]]; then
        frames=(table explorer explorer-menu explorer-hidden explorer-shown sidebar-hidden sidebar-shown grid panel-menu dismissed reopened minimized restored combined table-only sql quick-open draft worksheet close-draft keep-editing reopen-draft discard-edits projects packages files)
    fi
    mkdir -p "$output"
    xdotool windowfocus --sync "$window"
    xdotool windowsize --sync "$window" 720 480
    xdotool mousemove 1000 720
    sleep 1
    for name in "${frames[@]}"; do
        case "$name" in
            layout|table) key="" ;;
            workspace|closed|dismissed) key=Escape ;;
            explorer|explorer-shown) key=ctrl+3 ;;
            grid) key=ctrl+2 ;;
            sidebar-hidden|sidebar-shown) key=ctrl+b ;;
            explorer-menu|panel-menu|reopened) key=shift+F10 ;;
            minimized|explorer-hidden)
                xdotool key --clearmodifiers --delay 150 Up
                key=Return
                ;;
            restored) key=ctrl+2 ;;
            combined|worksheet) key=ctrl+4 ;;
            table-only) key=ctrl+8 ;;
            projects) key=ctrl+6 ;;
            packages) key=ctrl+7 ;;
            files) key=ctrl+5 ;;
            sql) key=ctrl+Tab ;;
            quick-open) key=ctrl+p ;;
            draft)
                xdotool type --clearmodifiers --delay 12 'Restore Draft'
                key=Return
                ;;
            close-draft)
                xdotool key --clearmodifiers --delay 180 ctrl+1
                xdotool type --clearmodifiers --delay 24 'unsaved'
                key=ctrl+w
                ;;
            keep-editing) key=Escape ;;
            reopen-draft) key=ctrl+w ;;
            discard-edits)
                # Tab must stay in the confirmation dialog, away from the app menu.
                xdotool key --clearmodifiers --delay 180 Tab
                key=Return
                ;;
            activities) key=ctrl+9 ;;
            activity-next) key=Down ;;
            activity-mcp) key=Right ;;
            activity-back) key=Escape ;;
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
                xdotool key --clearmodifiers --delay 160 space Tab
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
        if [[ $name == keep-editing || $name == discard-edits ]]; then
            python3 - "$XDG_CONFIG_HOME/kosh/console_tabs.json" "$name" <<'PY'
import json, sys, time
from pathlib import Path

keep = sys.argv[2] == "keep-editing"
for _ in range(40):
    state = json.loads(Path(sys.argv[1]).read_bytes())
    tabs = state["tabs"]
    if (len(tabs) == 2 + keep
            and [t["title"] for t in tabs[:2]] == ["Orders", "Query"]
            and (not keep or (state["active_idx"] == 2 and "unsaved" in tabs[2]["sql"]))):
        break
    time.sleep(0.1)
else:
    raise SystemExit(f"Draft or neighboring tabs incorrect after {sys.argv[2]}")
PY
        fi
        if [[ $name == explorer-hidden || $name == explorer-shown || $name == sidebar-* ]]; then
            # Removing the last dock tab and hiding a whole sidebar must both
            # reclaim its space. A blank but still open Explorer failed this test.
            python3 - "$XDG_CONFIG_HOME/kosh/workspace_layout.json" "$name" <<'PY'
import json, sys, time
from pathlib import Path

layout = Path(sys.argv[1])
key = sys.argv[2]
removed = key == "explorer-hidden"
visible = key.endswith("-shown")
expected = [["KoshExplorerPanel", "left"]] if removed else []
for _ in range(40):
    state = json.loads(layout.read_bytes()) if layout.exists() else {}
    left = state.get("dock_area", {}).get("left_dock", {})
    if (state.get("minimized_panels") == expected and left.get("open") == visible
            and ("KoshExplorerPanel" in json.dumps(left)) != removed and left["size"] > 0):
        break
    time.sleep(0.1)
else:
    raise SystemExit(f"Explorer did not settle after {key}")
PY
            if [[ $name == sidebar-hidden ]]; then
                # The header and shelf change. Compare only the center of the
                # document, including its position, across both hidden states.
                for frame in explorer-hidden sidebar-hidden; do
                    convert "$output/$frame.png" -crop 500x230+110+125 +repage "$HOME/$frame.png"
                done
                rc=0
                pixels="$(compare -fuzz 5% -metric AE "$HOME/explorer-hidden.png" "$HOME/sidebar-hidden.png" null: 2>&1)" || rc=$?
                if (( rc > 1 )) || ! awk -v n="$pixels" 'BEGIN { exit !(n+0 < 500) }'; then
                    echo "Sidebar still reserves space after minimize ($pixels pixels differ)" >&2
                    exit 1
                fi
            fi
        fi
        if [[ $name == minimized || $name == restored ]]; then
            # Check the saved placement as well as the rendered frame.
            python3 - "$XDG_CONFIG_HOME/kosh/workspace_layout.json" "$name" <<'PY'
import json, sys, time
from pathlib import Path

expected = [["KoshDataGridPanel", "center"]] if sys.argv[2] == "minimized" else []
for _ in range(30):
    layout = Path(sys.argv[1])
    if layout.exists() and json.loads(layout.read_bytes())["minimized_panels"] == expected:
        break
    time.sleep(0.1)
else:
    raise SystemExit(f"Unexpected dock state after {sys.argv[2]}")
PY
        fi
        if [[ $name == combined || $name == table-only || $name == worksheet ]]; then
            # A layout change preserves drafts and never executes restored SQL.
            python3 - "$XDG_CONFIG_HOME/kosh/console_tabs.json" "$name" <<'PY'
import json, sys, time
from pathlib import Path

active = 2 if sys.argv[2] == "worksheet" else 0
for _ in range(30):
    session = json.loads(Path(sys.argv[1]).read_bytes())
    tabs = session["tabs"]
    if (session["active_idx"] == active and tabs[2]["sql"] == "SELECT 42"
            and tabs[0]["view"]["browser"]
            and tabs[active]["view"].get("worksheet", False) == (sys.argv[2] != "table-only")):
        break
    time.sleep(0.1)
else:
    raise SystemExit(f"Unexpected presentation after {sys.argv[2]}")
PY
        fi
        if [[ $name == sql || $name == draft ]]; then
            # Wait for the debounced save. Check tab selection and unsaved text.
            python3 - "$XDG_CONFIG_HOME/kosh/console_tabs.json" "$name" <<'PY'
import json, sys, time
from pathlib import Path

hidden = sys.argv[2] == "sql"
for _ in range(30):
    session = json.loads(Path(sys.argv[1]).read_bytes())
    draft = session["tabs"][2]
    if (session["active_idx"] == (1 if hidden else 2)
            and draft.get("minimized", False) == hidden
            and draft["sql"] == "SELECT 42"):
        break
    time.sleep(0.1)
else:
    raise SystemExit(f"Unexpected tab state after {sys.argv[2]}")
PY
        fi
    done
    if [[ ${2:-} != restored ]]; then
        grep -Eq '"browser_idle_secs"[[:space:]]*:[[:space:]]*"30"' "$XDG_CONFIG_HOME/kosh/connections.json"
        grep -Eq '"read_only"[[:space:]]*:[[:space:]]*false' "$XDG_CONFIG_HOME/kosh/connections.json"
    fi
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
                exercise_keyboard "$KOSH_UI_CAPTURE_DIR" "${2:-}"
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
