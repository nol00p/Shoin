#!/usr/bin/env bash
# Run after cargo build with tmux installed. Exercise the real tty reader:
# a fake queue of parsed events cannot reproduce missed readiness edges.
set -eu
bin=${1:-"$PWD/target/debug/shoin"}
dir=$(mktemp -d)
mux() { tmux -L "shoin-burst-$$" -f /dev/null "$@"; }
trap 'mux kill-server 2>/dev/null || true; rm -rf "$dir"' EXIT
mkdir "$dir/shoin"
printf '[status]\nflash_ms = 60000\n' > "$dir/shoin/layout.conf"
seq 3000 > "$dir/test.md"
mux new-session -d -x 100 -y 25 -e XDG_STATE_HOME="$dir" \
    "exec '$bin' --config '$dir/shoin' '$dir/test.md'"
wait_for() {
    for ((i=0;i<100;i++)); do
        if mux capture-pane -p | tail -1 | grep -Fq "  $1:1 "; then return; fi
        sleep .05
    done
    mux capture-pane -p
    echo "expected line $1" >&2
    exit 1
}
# Show position for the whole test, then send nothing after the burst.
for ((i=0;i<100;i++)); do
    if mux capture-pane -p | grep -Eq '^ +1 '; then break; fi
    sleep .05
done
mux send-keys i Escape
wait_for 1
mux send-keys -l "$(printf '%2000s' '' | tr ' ' j)"
wait_for 2001
