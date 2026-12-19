#!/usr/bin/env bash
# Takes machines out of a meeting without a word, over a real network stack, and
# checks that nobody who stays stops hearing: sound goes round by every link, so it
# needs no new plan to go on.
#
#   scripts/lost-test.sh [bots]          (default: 8)
#
# The first bot creates the meeting, and so conducts it; the second is the one voice;
# the rest only listen. All are on one machine, made by the Linux kernel as a network
# namespace of its own. Then:
#
#   second  8   the first bot, which conducts, is killed
#   second 16   a bot that only listens is killed
#   second 30   the bots stop
#
# Expected: every bot that stays hears the voice in every second from the sixth on,
# whoever is lost, and the roster comes down by one each time.
#
# Needs Linux with ip and unshare, and either root or unprivileged user namespaces.
# Build first: cargo build -p palaver-bot
#
#   PALAVER_LOST_VERBOSE=1    print everything every bot said

set -euo pipefail

count="${1:-8}"
bot="${PALAVER_BOT:-$(dirname "$0")/../target/debug/palaver-bot}"
first_at=8
second_at=16
seconds=30

if [ "$count" -lt 5 ]; then
    echo "five bots at least: two are lost, and one of the rest is the voice" >&2
    exit 2
fi

if [ -z "${PALAVER_LOST_INSIDE:-}" ]; then
    [ -x "$bot" ] || { echo "no bot at $bot: cargo build -p palaver-bot" >&2; exit 2; }
    # A private user and network namespace: nothing outside is touched, and
    # everything made here goes when this process does.
    export PALAVER_LOST_INSIDE=1
    if [ "$(id -u)" = 0 ]; then
        exec unshare --net "$0" "$@"
    fi
    exec unshare --map-root-user --net "$0" "$@"
fi

out="$(mktemp -d)"
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$out"' EXIT
ip link set lo up

began="$(date +%s)"
# until_second <n>: wait until that many seconds after the first bot was started.
until_second() {
    local now
    now="$(date +%s)"
    if [ $((began + $1)) -gt "$now" ]; then
        sleep $((began + $1 - now))
    fi
}

# Every bot has a port of its own; none asks a STUN server.
"$bot" create --bind 127.0.0.1:4401 --no-stun --silent \
    --seconds "$seconds" >"$out/bot1" 2>&1 &
pid1="$!"
for _ in $(seq 50); do
    grep -q '^ticket ' "$out/bot1" && break
    sleep 0.1
done
ticket="$(sed -n 's/^ticket //p' "$out/bot1")"
[ -n "$ticket" ] || { echo "the first bot gave no ticket" >&2; cat "$out/bot1" >&2; exit 1; }

staying=""
pid3=""
for n in $(seq 2 "$count"); do
    voice="--silent"
    if [ "$n" = 2 ]; then voice="--speaker 1"; fi
    # shellcheck disable=SC2086
    "$bot" join "$ticket" --bind "127.0.0.1:$((4400 + n))" --no-stun $voice \
        --seconds "$seconds" >"$out/bot$n" 2>&1 &
    if [ "$n" = 3 ]; then pid3="$!"; else staying="$staying $!"; fi
done

until_second "$first_at"
echo "second $first_at: the bot that conducts is killed"
kill -9 "$pid1"
until_second "$second_at"
echo "second $second_at: a bot that listens is killed"
kill -9 "$pid3"
# shellcheck disable=SC2086
wait $staying
if [ -n "${PALAVER_LOST_VERBOSE:-}" ]; then
    tail -n +1 "$out"/bot* | grep -v '^ticket \|^reply '
fi

fail=0
said() { grep "^second $2:" "$out/$1" || true; }
# expect <bot> <second> <text>: what it said that second holds the text.
expect() {
    case "$(said "$1" "$2")" in
        *"$3"*) ;;
        *) echo "FAIL: $1 at second $2 should say '$3', said: $(said "$1" "$2")" >&2; fail=1 ;;
    esac
}

# A joiner's clock began a moment after the first bot's, so these are a little
# after the second something happened by the first bot's.
for n in $(seq 4 "$count"); do
    who="bot$n"
    # It heard the voice in every second, whoever was lost. The last second or two
    # are the meeting's end, where bots stop one after another.
    # (A bot now and then takes a moment of the voice for another pitch as well, when
    # the way the sound comes by changes and it is played a little faster or slower.)
    for s in $(seq 6 $((seconds - 3))); do
        if ! said "$who" "$s" | grep -Eq 'hears \[([0-9]+, )*1(, [0-9]+)*\]'; then
            echo "FAIL: $who at second $s should hear voice 1, said: $(said "$who" "$s")" >&2
            fail=1
        fi
    done
    expect "$who" $((first_at - 2)) "roster $count,"
    expect "$who" $((second_at - 2)) "roster $((count - 1)),"
    expect "$who" $((seconds - 3)) "roster $((count - 2)),"
    said "$who" $((first_at - 2)) | sed "s/^/$who before:      /"
    said "$who" $((second_at - 2)) | sed "s/^/$who one lost:    /"
    said "$who" $((seconds - 3)) | sed "s/^/$who two lost:    /"
done

if [ "$fail" != 0 ]; then
    echo "FAILED" >&2
    exit 1
fi
echo "ok: $count bots, the conductor lost and then another, and the voice never stopped"
