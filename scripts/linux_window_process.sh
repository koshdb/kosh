# The AppImage launcher spawns the real window as a child. Keep both in a
# private process group so teardown also works if the launcher exits first.
start_window() {
    local log=$1
    shift
    set +m
    setsid "$@" > >(stdbuf -o0 head -c 2097152 > "$log"; cat >/dev/null) 2>&1 &
    pid=$!
}

stop_window() {
    [[ -n "${pid:-}" ]] || return 0
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
    for _ in {1..30}; do
        kill -0 -- "-$pid" 2>/dev/null || break
        sleep 0.1
    done
    kill -KILL -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
