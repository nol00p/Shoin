#!/usr/bin/env bash
# Run after cargo build with tmux installed. Each case gets fresh state.
set -eu
bin=${1:-"$PWD/target/debug/shoin"}
root=$(mktemp -d)
mux() { tmux -L "shoin-history-$$" -f /dev/null "$@"; }
trap 'mux kill-server 2>/dev/null || true; rm -rf "$root"' EXIT
mux new-session -d -s keeper
wait_for() {
    for ((i=0;i<100;i++)); do
        if "$@"; then return; fi
        sleep .05
    done
    capture || true
    echo "timeout in $action" >&2
    exit 1
}
capture() { mux capture-pane -pt editor; }
ready() { capture | grep -q needle; }
submitted() { capture | grep -q ':456'; }
dismissed() { ! submitted; }
exited() { ! mux has-session -t editor 2>/dev/null; }
saved() { grep -qs $'\t:\t123$' "$dir/shoin/history"; }
for action in TERM HUP :q ':q!' :wq :x ZZ ZQ leader :qa ':qa!' :qall :Q :wqa :close readonly; do
    dir=$(mktemp -d "$root/XXXXXXXX")
    echo needle > "$dir/file.md"
    mkdir "$dir/shoin"
    touch "$dir/shoin/keys.conf"
    # These sequences have no default bindings. Exercise both quit actions.
    if [[ $action == ZZ || $action == ZQ ]]; then
        printf '%s\n' '[keys.normal]' '"ZZ" = "write_quit"' '"ZQ" = "force_quit"' > "$dir/shoin/keys.conf"
    fi
    flag=
    if [[ $action == readonly ]]; then flag=-R; fi
    mux new-session -d -s editor -e XDG_CONFIG_HOME="$dir" -e XDG_STATE_HOME="$dir" \
        "exec '$bin' $flag --config '$dir/shoin' '$dir/file.md'"
    wait_for ready
    mux send-keys -t editor /needle Enter :123 Enter :456
    wait_for submitted
    capture | grep -E 'needle|:456'
    mux send-keys -t editor Escape
    wait_for dismissed
    case $action in
        TERM) kill -TERM "$(mux display-message -pt editor '#{pane_pid}')" ;;
        HUP) mux kill-pane -t editor ;;
        ZZ|ZQ) mux send-keys -t editor "$action" ;;
        leader) mux send-keys -t editor Space q ;;
        # Neither command quits. Confirm that the following quit was recorded.
        :close) mux send-keys -t editor :close Enter :q Enter ;;
        :wqa) mux send-keys -t editor :wqa Enter :qa Enter ;;
        readonly) mux send-keys -t editor q ;;
        *) mux send-keys -t editor "$action" Enter ;;
    esac
    wait_for saved
    wait_for exited
    case $action in
        :close) grep -q $'\t:\tq$' "$dir/shoin/history" ;;
        :wqa) grep -q $'\t:\tqa$' "$dir/shoin/history" ;;
    esac
    grep -q $'\t/\tneedle$' "$dir/shoin/history"
    echo "$action passed"
done
