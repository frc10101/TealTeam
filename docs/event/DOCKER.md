# Running TealTeam with Docker

For a team that wants the scouting server without setting up a Pi the TealTeam way ([SETUP_GUIDE.md](SETUP_GUIDE.md)). One machine runs two containers:

- **`tealteam`**: the same `tt-web` a Pi runs (`deploy/build-release.sh`), with the offline client inside it, plus `tt-ops`. The database, its backups and the HTTPS certificate authority sit in one Docker volume.
- **`lan`**: the Pi's wired event LAN ([PI_NETWORK.md](PI_NETWORK.md)) on this machine's Ethernet port. The port gets 10.101.0.1, laptops on the switch get 10.101.0.x leases with no gateway, and `tealteam.local` resolves over DNS and mDNS. It uses the Pi's own dnsmasq and Avahi files ([deploy/docker/lan/lan.sh](../../deploy/docker/lan/lan.sh)).

```
   Chromebooks ──(Ethernet)──▶ unmanaged switch ──▶ this machine's Ethernet port  10.101.0.1
                                                     ├─ lan:      DHCP, DNS, mDNS
                                                     └─ tealteam: :80 :443 (and :8080 :8443)
```

**Status: not yet built or run in Docker.** What has run: `lan.sh` in a rootless network namespace on a veth pair (no NetworkManager). It set the address, opened and closed the firewall rules, and answered `tealteam.local` over DNS, and dnsmasq offered a 10.101.0.x lease with DNS 10.101.0.1 and no router. Untested: the images building, the NetworkManager path, Avahi, a real Chromebook getting a lease. Update this line once they have run.

## What you need

- **For the event LAN: a Linux machine with a wired Ethernet port** that is not its internet connection: a Raspberry Pi 4/5 (64-bit Raspberry Pi OS) or a Linux laptop. A USB Ethernet adapter works. Docker Desktop on a Mac or Windows PC runs the server, but cannot give it a real port, so laptops reach it over an existing network instead (see [Without the event LAN](#without-the-event-lan)).
- An unmanaged switch and Ethernet cables for the Chromebooks.
- Docker Engine with the Compose plugin (`docker compose version` should print v2.24 or newer). On a Pi or Debian/Ubuntu: `curl -fsSL https://get.docker.com | sh`.
- Internet **once**, to build the images. The event itself needs none.

## Start it

From a checkout of this repository:

```sh
ip link                                   # find the Ethernet port: enp3s0, eth0, enx...
cp docker.env.example docker.env
# edit docker.env: LAN_INTERFACE=<that port>
sudo docker compose up -d --build
```

The first build compiles everything and takes about 10 minutes on a laptop, longer on a Pi. Later builds reuse the cache.

Cable the port to the switch, then check:

```sh
sudo docker compose ps                    # tealteam "healthy", lan "running"
sudo docker compose logs lan              # ends with "lan: ready."
curl http://localhost/health
```

`docker compose logs lan` shows each Chromebook's lease as it is handed out (`DHCPACK(enp3s0) 10.101.0.66 ...`). On a Chromebook on the switch, open **http://tealteam.local/**. If the name does not resolve, use **http://10.101.0.1/**. **The first account made is the admin**, so make yours first.

### What `lan` does to the host

It runs on the host's network with `NET_ADMIN`, and talks to the host's NetworkManager and Avahi over D-Bus. While it runs:

- **The address.** If NetworkManager manages the port (Raspberry Pi OS, Ubuntu desktop, most laptops), it adds and brings up a profile named `tealteam-lan-docker`: static 10.101.0.1/24, never a default route, and no autoconnect. Otherwise it sets the address with `ip addr`. If the cable comes out and goes back in, it brings the address back within 5 seconds.
- **The firewall.** It lets DHCP (67), DNS (53) and mDNS (5353) in on that port with iptables rules commented `tealteam-lan`, so ufw does not block them. **firewalld** (Fedora) is not covered. There, run `sudo firewall-cmd --zone=trusted --add-interface=<port>` once.
- **The name.** If the host runs Avahi (Raspberry Pi OS and most Linux desktops do), it publishes `tealteam.local → 10.101.0.1` through it. Otherwise it runs an Avahi of its own on that port.

`docker compose stop` removes all three. The port then has no address, so the machine hands out nothing on another network.

**It refuses a port that is already on another network**: one with an address of its own, or the machine's default route. That keeps it from handing out addresses on a school or home network. Unplug the port from that network, or name another port, and run `sudo docker compose up -d` again. A Wi-Fi interface is refused too: the event LAN is wired only.

## HTTPS and the offline client

Over plain `http://`, Chrome turns off the service worker, so pages stop working when the laptop loses the server. For pages that keep working offline, use HTTPS:

1. On each Chromebook, open `http://tealteam.local/ca.crt` and trust it once ([HTTPS_SETUP.md](HTTPS_SETUP.md) has the steps).
2. Use **https://tealteam.local/** from then on.

The certificate already covers `tealteam.local`, `tealteam` and `10.101.0.1`. The CA is made on first start and kept in the volume. If you delete the volume, it makes a new CA, and every Chromebook has to trust the new one.

## Without the event LAN

With `LAN_INTERFACE` empty (and always on Docker Desktop), `lan` idles and the server answers on whatever network the machine is already on: `http://<its address>/`, or `https://<its address>/` once that address is in `TLS_NAMES`. Give the machine a fixed address (a DHCP reservation on the router), since the printed cards and the certificate must match it. That network has to let the laptops reach each other's machines; venue and school Wi-Fi often does not.

## Day-to-day commands

| Task | Command |
| --- | --- |
| Start / stop | `docker compose up -d` / `docker compose stop` |\n| See leases and LAN problems | `docker compose logs -f lan` |
| Follow the log | `docker compose logs -f` |
| Back up now | `docker compose exec tealteam tt-web backup` |
| Check the newest backup restores | `docker compose exec tealteam tt-web check-backup` |
| Copy the backups out (to a USB stick, say) | `docker compose cp tealteam:/data/backups ./backups` |
| Status report | `docker compose exec tealteam tt-ops --once` |
| Upgrade after `git pull` | `docker compose up -d --build` (data is kept) |

The server takes a snapshot every 10 minutes into `/data/backups` and keeps a day of them. They live in the same volume as the database, so copy them off the machine before and during the event.

`tt-ops` inside the container shows the database, people and backups. Its restart, stop and power-off actions use systemd and do not work in a container; use `docker compose restart` instead.

## Preparing an event

`deploy/event/prep-event.sh` creates accounts, the event and the schedule over HTTP, so it works against the container like it does against a Pi. Run it from the checkout on the host:

```sh
cp deploy/profiles/ftc-qual-4robot.env deploy/profiles/our-event.env   # edit the PREP_ lines
deploy/event/prep-event.sh deploy/profiles/our-event.env --url http://127.0.0.1:8080
```

The profile's top section (the Pi's `.env`) does not apply here. Put those settings in `docker.env`.

## Data

Everything lives in the `tealteam-data` volume:

```
/data/tealteam.db     the database (plus -wal and -shm files while it runs)
/data/backups/        10-minute snapshots
/data/tls/            the CA and the server certificate
```

`docker compose down` keeps the volume. **`docker compose down -v` deletes it, and the event's scouting with it.**

To put a backup back, stop the server. Then move the old database **and its `-wal` and `-shm` files** aside together (a leftover `-wal` would be replayed into the restored one), and copy the snapshot in. The [PI_STORAGE.md](PI_STORAGE.md) procedure, in a one-off container on the same volume:

```sh
docker compose exec tealteam tt-web check-backup /data/backups/<file>.db   # first, while it runs
docker compose stop
docker compose run --rm --entrypoint sh tealteam -c \
  'old=/data/replaced-$(date +%H%M); mkdir "$old" && mv /data/tealteam.db* "$old"/ && cp /data/backups/<file>.db /data/tealteam.db'
docker compose start
```

A backup from outside the volume goes in first with `docker compose cp <file>.db tealteam:/data/backups/`.

## Limits

- **One machine.** There is no cloud tier. The container is the event's only server, as the Pi is.
- **Ports 80 and 443 must be free on the host.** A host web server on them stops `docker compose up`.
- **No phone tether.** The Pi's `tealteam-uplink` profile and the server's tether watch (`TETHER_INTERFACES`) are not set up in the container. Sync with the machine's own internet, before or after the event.
- **Do not run it beside `deploy/pi/network/setup.sh` or `deploy/laptop/omenMaxwell-setup.sh`** on the same port. Both serve DHCP there too.
