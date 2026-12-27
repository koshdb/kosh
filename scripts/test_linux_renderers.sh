#!/usr/bin/env bash
# Run on private displays. Check an unconfigured launch and the explicit Vulkan path.
set -euo pipefail
output="${KOSH_UI_CAPTURE_DIR:?Set a directory for the comparison screenshots}"
unset KOSH_RENDERER LIBGL_ALWAYS_SOFTWARE WAYLAND_DISPLAY
KOSH_UI_CAPTURE_DIR="$output/auto" \
    xvfb-run -a -s "-screen 0 1280x800x24" bash scripts/test_linux_window.sh "$1"
KOSH_RENDERER=vulkan KOSH_UI_CAPTURE_DIR="$output/vulkan" \
    xvfb-run -a -s "-screen 0 1280x800x24" bash scripts/test_linux_window.sh "$1"
KOSH_UI_CAPTURE_DIR="$output/restored" \
    xvfb-run -a -s "-screen 0 1280x800x24 -nolisten tcp" bash scripts/test_linux_window.sh "$1" restored

# The footer includes live RAM readings. Compare the rest of each compact frame.
for name in layout workspace activities activity-next activity-mcp activity-back drivers extensions themes registry closed sessions profile select-edit edit limit saved; do
    for mode in auto vulkan; do
        file="$output/$mode/$name.png"
        test "$(identify -format '%wx%h' "$file")" = 720x480
        convert "$file" -crop 720x450+0+0 +repage "$output/$mode/$name.miff"
    done
    status=0
    difference="$(compare -metric RMSE "$output/auto/$name.miff" \
        "$output/vulkan/$name.miff" null: 2>&1)" || status=$?
    rm "$output/auto/$name.miff" "$output/vulkan/$name.miff"
    echo "$name renderer RMSE $difference"
    # ImageMagick reports 1 for different pixels and 2 for errors.
    if (( status > 1 )) || ! awk -F '[()]' 'NF == 3 && $2 ~ /^[0-9]+([.][0-9]+)?(e[-+]?[0-9]+)?$/ && $2 < 0.03 { ok=1 } END {exit !ok}' <<<"$difference"; then
        echo "Unexpected difference between renderers for $name" >&2
        exit 1
    fi
done
