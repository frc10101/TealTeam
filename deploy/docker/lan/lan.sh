#!/usr/bin/env bash
# The event LAN on LAN_INTERFACE, from the `lan` container (docker-compose.yml),
# which runs on the host's network with NET_ADMIN and the host's D-Bus socket.
# What the Pi's setup.sh and deploy/laptop/omenMaxwell-setup.sh do on the host:
#
#   1. 10.101.0.1/24 on the port: a NetworkManager profile (tealteam-lan-docker,
#      static, never a default route) when the host's NetworkManager manages
#      it, else `ip addr` directly.
#   2. dnsmasq on that port only: 10.101.0.50-250 with no gateway, and
#      tealteam.local / tealteam over plain DNS (deploy/pi/network's file).
#   3. tealteam.local over mDNS: through the host's Avahi when it runs, else
#      an Avahi of our own on that port. ChromeOS asks mDNS for .local names.
#   4. DHCP, DNS and mDNS let in on that port in the host's iptables (ufw).
#
# The web app's own ports (80, 443, 8080, 8443) are published by Docker on
# every host address, 10.101.0.1 among them.
#
# It refuses a port that is already on another network (an address of its own
# or the default route), so it never hands out addresses on a home or school
# LAN. Stopping the container takes the address, rules and names away again.
# LAN_INTERFACE unset or "off": does nothing and waits.

set -euo pipefail

IF="${LAN_INTERFACE:-}"
ADDR=10.101.0.1
PROFILE=tealteam-lan-docker
RULE=tealteam-lan
pids=()
mode=""
ipt=""

say() { printf 'lan: %s\n' "$*"; }
fail() { say "ERROR: $*"; exit 1; }

case "${IF,,}" in
    "" | off | none)
        say "LAN_INTERFACE is not set in docker.env: no event LAN from this machine."
        say "The server still answers on this machine's own network."
        exec sleep infinity
        ;;
esac

ip link show dev "$IF" > /dev/null 2>&1 \
    || fail "no interface '$IF' on this machine. Wired ones: $(ip -o link show | awk -F': ' '$2 ~ /^(en|eth)/ { printf "%s ", $2 }')"
[[ ! -d /sys/class/net/$IF/wireless ]] || fail "$IF is Wi-Fi: the event LAN is wired only (docs/event/PI_NETWORK.md)"

has_addr() { ip -4 -o addr show dev "$IF" | grep -q " $ADDR/"; }

# Never on someone else's network.
if ip -4 route show default | grep -qw "dev $IF"; then
    fail "$IF carries this machine's default route, so it is on another network. Unplug it from that network (or name another port) and restart."
fi
foreign="$(ip -4 -o addr show dev "$IF" | awk '{ print $4 }' | grep -v "^$ADDR/" || true)"
[[ -z $foreign ]] || fail "$IF already has $foreign from another network. Unplug it from that network (or name another port) and restart."

cleanup() {
    trap - EXIT TERM INT
    say "stopping: taking the event LAN off $IF"
    for pid in "${pids[@]}"; do kill "$pid" 2> /dev/null || true; done
    if [[ -n $ipt ]]; then
        while read -r rule; do
            # shellcheck disable=SC2086 # the rule is words for iptables
            $ipt ${rule/-A/-D} 2> /dev/null || true
        done < <($ipt -S INPUT 2> /dev/null | grep -- "--comment $RULE" || true)
    fi
    case "$mode" in
        nm) nmcli connection down "$PROFILE" > /dev/null 2>&1 || true ;;
        ip) ip addr del "$ADDR/24" dev "$IF" 2> /dev/null || true ;;
    esac
}
trap cleanup EXIT
trap 'exit 0' TERM INT

# 1. The address.
nm_state="$(nmcli -g GENERAL.STATE device show "$IF" 2> /dev/null || true)"
if [[ -n $nm_state && $nm_state != *unmanaged* ]]; then
    mode=nm
    settings=(connection.interface-name "$IF" connection.autoconnect no
        ipv4.method manual ipv4.addresses "$ADDR/24" ipv4.never-default yes
        ipv4.ignore-auto-dns yes ipv6.method disabled)
    if nmcli -t -f NAME connection show | grep -qx "$PROFILE"; then
        nmcli connection modify "$PROFILE" "${settings[@]}"
    else
        nmcli connection add type ethernet con-name "$PROFILE" "${settings[@]}" > /dev/null
    fi
    say "$IF is NetworkManager's: using its profile $PROFILE"
else
    mode=ip
    say "$IF is not NetworkManager's: setting the address directly"
fi

address_up() {
    if [[ $mode == nm ]]; then
        nmcli -t -f NAME connection show --active | grep -qx "$PROFILE" \
            || nmcli --wait 15 connection up "$PROFILE" > /dev/null 2>&1
    else
        ip link set "$IF" up && ip addr replace "$ADDR/24" dev "$IF"
    fi
}
until address_up && has_addr; do
    say "waiting for $IF to come up as $ADDR: is it cabled to the switch, and the switch on?"
    sleep 5
done
say "$IF is $ADDR"

# 4. The firewall, before anything listens. Whichever iptables backend holds
# the host's rules; with none, nothing is blocked and this adds harmless rules.
if iptables-legacy -S INPUT 2> /dev/null | grep -q '^-A' && ! iptables-nft -S INPUT 2> /dev/null | grep -q '^-A'; then
    ipt=iptables-legacy
else
    ipt=iptables-nft
fi
for rule in "-p udp --dport 67" "-p udp --dport 53" "-p tcp --dport 53" "-p udp --dport 5353"; do
    # shellcheck disable=SC2086
    $ipt -C INPUT -i "$IF" $rule -m comment --comment "$RULE" -j ACCEPT 2> /dev/null \
        || $ipt -I INPUT -i "$IF" $rule -m comment --comment "$RULE" -j ACCEPT 2> /dev/null \
        || { say "could not open the firewall ($ipt); if laptops get no address, allow UDP 67 and 53 in on $IF"; ipt=""; break; }
done

# 2. DHCP and DNS.
sed "s/^interface=.*/interface=$IF/" /etc/tealteam/dnsmasq-tealteam.conf > /run/dnsmasq-tealteam.conf
dnsmasq --keep-in-foreground --conf-file=/run/dnsmasq-tealteam.conf \
    --user=root --pid-file= --dhcp-leasefile=/run/dnsmasq.leases \
    --log-facility=- --log-dhcp &
pids+=($!)
say "DHCP 10.101.0.50-250 (no gateway) and DNS for tealteam.local on $IF"

# 3. mDNS.
avahi-publish -a -R tealteam.local "$ADDR" > /dev/null 2>&1 &
pub=$!
sleep 2
if kill -0 "$pub" 2> /dev/null; then
    pids+=("$pub")
    say "tealteam.local -> $ADDR over mDNS, through this machine's Avahi"
else
    mkdir -p /run/avahi-daemon
    cat > /run/avahi-daemon.conf << EOF
[server]
host-name=tealteam
domain-name=local
use-ipv6=no
allow-interfaces=$IF
enable-dbus=no
[publish]
publish-workstation=no
EOF
    avahi-daemon -f /run/avahi-daemon.conf --no-drop-root --no-chroot --no-rlimits &
    pids+=($!)
    say "tealteam.local -> $ADDR over mDNS, from an Avahi of our own on $IF"
fi

say "ready. Chromebooks on the switch: https://tealteam.local/ (trust http://tealteam.local/ca.crt first), or http://$ADDR/"

# Keep the address through a cable pulled and put back: NetworkManager drops
# the profile with the carrier and does not bring it back by itself.
while sleep 5; do
    for pid in "${pids[@]}"; do
        kill -0 "$pid" 2> /dev/null || fail "a LAN process (pid $pid) stopped; see the lines above"
    done
    if ! has_addr; then
        say "$IF lost $ADDR (cable out?); bringing it back"
        address_up || true
    fi
done
