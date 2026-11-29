# The Pi's wired event LAN (docs/event/PI_NETWORK.md) from a container: the
# host's Ethernet port at 10.101.0.1, DHCP with no gateway, DNS and mDNS for
# tealteam.local. Built by docker-compose.yml (context: the repo root) and run
# on the host's network; lan.sh says how.
FROM debian:bookworm-slim

# dnsmasq-base: the binary without Debian's service around it. nmcli comes
# with network-manager, whose daemon never runs here: nmcli talks to the
# host's over its D-Bus socket.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        dnsmasq-base avahi-daemon avahi-utils network-manager iproute2 iptables \
    && rm -rf /var/lib/apt/lists/*

# The Pi's own files, so the two stay one setup: lan.sh puts the interface
# into the dnsmasq one.
COPY deploy/pi/network/dnsmasq-tealteam.conf /etc/tealteam/dnsmasq-tealteam.conf
COPY deploy/pi/network/tealteam-http.service.avahi /etc/avahi/services/tealteam.service
COPY deploy/docker/lan/lan.sh /usr/local/bin/lan.sh

ENTRYPOINT ["lan.sh"]
