#!/usr/bin/env bash
# Cuts a meeting in two and lets it come together again, over a real network stack:
# bots on two machines, made by the Linux kernel as network namespaces, and the cable
# to one of them pulled out for a while.
#
#   scripts/heal-test.sh [left] [right]          (default: 3 bots and 2)
#
#   left (10.0.1.2, `left` bots) -- net -- right (10.0.2.2, `right` bots)
#
# The first bot on the left creates the meeting and is voice 1; the first on the right
# is voice 2; the rest only listen. Then:
#
#   second  8   the cable to `right` is pulled out
#   second 20   it is put back
#   second 40   the bots stop
#
# Expected: one meeting before; two while apart, each side hearing only its own voice;
# and one again after, everyone hearing both voices. Whoever conducts a piece goes on
# dialling the others, which is what brings them together.
#
# A bot whose links all crossed the cable is alone at first, and finds those on its
# own side by dialling everyone it knew of. One that is all there is of its side
# keeps the roster it had: it has no meeting to conduct.
#
# Needs Linux with ip and unshare, and either root or unprivileged user namespaces.
# Build first: cargo build -p palaver-bot
#
#   PALAVER_HEAL_VERBOSE=1    print everything every bot said

set -euo pipefail

left="${1:-3}"
right="${2:-2}"
bot="${PALAVER_BOT:-$(dirname "$0")/../target/debug/palaver-bot}"
cut_at=8
mend_at=20
seconds=40

if [ "$left" -lt 1 ] || [ "$right" -lt 1 ]; then
    echo "a bot at least on each side" >&2
    exit 2
fi

if [ -z "${PALAVER_HEAL_INSIDE:-}" ]; then
    [ -x "$bot" ] || { echo "no bot at $bot: cargo build -p palaver-bot" >&2; exit 2; }
    # A private user, mount and network namespace: nothing outside is touched, and
    # everything made here goes when this process does.
    export PALAVER_HEAL_INSIDE=1
    if [ "$(id -u)" = 0 ]; then
        exec unshare --mount --net "$0" "$@"
    fi
    exec unshare --map-root-user --mount --net "$0" "$@"
fi

out="$(mktemp -d)"
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$out"' EXIT

mount -t tmpfs tmpfs /run
mkdir -p /run/netns
for ns in net left right; do
    ip netns add "$ns"
    ip -n "$ns" link set lo up
done

# cable <name> <machine> <its address> <net's address>: a cable from net to a machine.
cable() {
    ip link add "$1" netns net type veth peer name eth0 netns "$2"
    ip -n net addr add "$4" dev "$1"
    ip -n "$2" addr add "$3" dev eth0
    ip -n net link set "$1" up
    ip -n "$2" link set eth0 up
}
cable to-left left 10.0.1.2/24 10.0.1.1/24
cable to-right right 10.0.2.2/24 10.0.2.1/24
ip -n left route add default via 10.0.1.1
ip -n right route add default via 10.0.2.1
ip netns exec net sysctl -qw net.ipv4.ip_forward=1

began="$(date +%s)"
# until_second <n>: wait until that many seconds after the first bot was started.
until_second() {
    local now
    now="$(date +%s)"
    if [ $((began + $1)) -gt "$now" ]; then
        sleep $((began + $1 - now))
    fi
}

# Every bot has a port of its own on its machine; none asks a STUN server.
ip netns exec left "$bot" create --bind 10.0.1.2:4401 --no-stun --speaker 1 \
    --seconds "$seconds" >"$out/left1" 2>&1 &
bots="$!"
for _ in $(seq 50); do
    grep -q '^ticket ' "$out/left1" && break
    sleep 0.1
done
ticket="$(sed -n 's/^ticket //p' "$out/left1")"
[ -n "$ticket" ] || { echo "the first bot gave no ticket" >&2; cat "$out/left1" >&2; exit 1; }

# join <machine> <address> <number on it> <voice options>
join() {
    # shellcheck disable=SC2086
    ip netns exec "$1" "$bot" join "$ticket" --bind "$2:$((4400 + $3))" --no-stun $4 \
        --seconds "$seconds" >"$out/$1$3" 2>&1 &
    bots="$bots $!"
}
for n in $(seq 2 "$left"); do
    join left 10.0.1.2 "$n" "--silent"
done
join right 10.0.2.2 1 "--speaker 2"
for n in $(seq 2 "$right"); do
    join right 10.0.2.2 "$n" "--silent"
done

until_second "$cut_at"
echo "second $cut_at: the cable to right is pulled out"
ip -n net link set to-right down
until_second "$mend_at"
echo "second $mend_at: it is put back"
ip -n net link set to-right up
# shellcheck disable=SC2086
wait $bots
if [ -n "${PALAVER_HEAL_VERBOSE:-}" ]; then
    tail -n +1 "$out"/left* "$out"/right* | grep -v '^ticket \|^reply '
fi

# What each bot said: a little before the cut, a little before the cable was put
# back, and a little before the end. A joiner's clock began a moment after the
# first bot's, which is why none of these is the second something happened.
before=$((cut_at - 2))
apart=$((mend_at - 2))
after=$((seconds - 3))
said() { grep "^second $2:" "$out/$1" || true; }

fail=0
# expect <bot> <second> <what its line should hold>
expect() {
    case "$(said "$1" "$2")" in
        *"$3"*) ;;
        *) echo "FAIL: $1 at second $2 should say '$3'" >&2; fail=1 ;;
    esac
}
# refuse <bot> <second> <what its line should not hold>
refuse() {
    case "$(said "$1" "$2")" in
        *"$3"*) echo "FAIL: $1 at second $2 should not say '$3'" >&2; fail=1 ;;
        "") echo "FAIL: $1 said nothing at second $2" >&2; fail=1 ;;
        *) ;;
    esac
}
everyone=$((left + right))
for side in left right; do
    # While apart, the left must not hear voice 2, nor the right voice 1.
    if [ "$side" = left ]; then
        count="$left"; voice=1; unheard="2]"
    else
        count="$right"; voice=2; unheard="hears [1"
    fi
    for n in $(seq "$count"); do
        who="$side$n"
        echo "$who before: $(said "$who" "$before")"
        echo "$who apart:  $(said "$who" "$apart")"
        echo "$who after:  $(said "$who" "$after")"
        expect "$who" "$before" "roster $everyone,"
        refuse "$who" "$apart" "$unheard"
        if [ "$count" -gt 1 ]; then
            expect "$who" "$apart" "roster $count,"
            if [ "$n" != 1 ]; then expect "$who" "$apart" "hears [$voice]"; fi
        fi
        expect "$who" "$after" "roster $everyone,"
        if [ "$n" = 1 ]; then
            # The one with a voice hears the other side's, when there is a way to it.
            other=$((3 - voice))
            expect "$who" "$before" "hears [$other]"
            expect "$who" "$after" "hears [$other]"
        else
            expect "$who" "$before" "hears [1, 2]"
            expect "$who" "$after" "hears [1, 2]"
        fi
    done
done

[ "$fail" = 0 ] && echo "ok: $left and $right, apart for $((mend_at - cut_at)) seconds"
exit "$fail"
