#!/usr/bin/env bash
# Run inside an isolated Xvfb display. Reject an empty application window.
set -euo pipefail
export HOME="${RUNNER_TEMP:-/tmp}/kosh-window-$$"
export XDG_CONFIG_HOME="$HOME/config"
export XDG_CACHE_HOME="$HOME/cache"
export XDG_DATA_HOME="$HOME/data"
export LIBGL_ALWAYS_SOFTWARE=1
export RUST_LOG=warn,gpui::platform::linux::x11=info
export APPIMAGE_EXTRACT_AND_RUN=1
mkdir -p "$XDG_CONFIG_HOME/kosh"
printf '{"auto_check_updates":false}\n' > "$XDG_CONFIG_HOME/kosh/preferences.json"
"$1" > "$HOME/launch.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; cat "$HOME/launch.log"' EXIT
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
            exit 0
        fi
    fi
    sleep 1
done
xdotool search --onlyvisible --name . getwindowname %@ || true
echo "Kosh did not render a populated window" >&2
exit 1
