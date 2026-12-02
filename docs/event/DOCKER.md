# Running the TealTeam server with Docker

Docker is the supported way to run the event server. This page is the
reference: what the two containers do, the day-to-day commands, and how to
restore a backup. The step-by-step event checklist is
[../guides/EVENT_SETUP.md](../guides/EVENT_SETUP.md).

To run TealTeam on your own Windows, Mac or Linux computer, with fake data or
to run the checks, see
[../guides/RUN_WITH_DOCKER.md](../guides/RUN_WITH_DOCKER.md). That uses
`docker-compose.dev.yml` and never this page's containers or volume.

**Docker** runs a program in a sealed box called a **container**, built from a
recipe (the `Dockerfile`). `docker compose` starts the containers listed in
`docker-compose.yml` together.

One laptop runs two containers:

- **`tealteam`**: the server, `tt-web`, built from this checkout. Its
  database, backups and HTTPS certificate authority sit in one Docker
  **volume** (storage that survives rebuilds) named `tealteam-data`.
- **`lan`**: turns the laptop's Ethernet port into the event network. The
  port gets the address 10.101.0.1, Chromebooks and phones on the switch get
  10.101.0.x addresses with no gateway (so no internet), and the name
  `tealteam.local` points at the server. The scripts are in
  [deploy/docker/lan/](../../deploy/docker/lan/) (`lan.sh` says how it works).

```
   Chromebooks ──(Ethernet)──▶ switch ──▶ the laptop's Ethernet port  10.101.0.1
                                           ├─ lan:      addresses, name lookup
                                           └─ tealteam: ports 80, 443 (and 8080, 8443)
```

> **Not yet run.** The Docker images have not been built since they were
> brought to this branch, and nothing here has been tried on the real event
> laptop, Chromebooks or phones. What has run: `lan.sh` in a test network
> namespace, where it set the address, opened and closed its firewall rules,
> answered `tealteam.local`, and handed out a 10.101.0.x address with no
> gateway. The first build and a full rehearsal are the first things to do
> ([../plan/ACTION_ITEMS.md](../plan/ACTION_ITEMS.md)). Update this box once
> they have run.

## What you need

- A **Linux** laptop with a wired Ethernet port that is not its internet
  connection (a USB Ethernet adapter works). Which Linux is not decided; the
  code only needs Docker Engine with the Compose plugin.
- Docker Engine with the Compose plugin: `docker compose version` should
  print v2.24 or newer.
- A network switch and Ethernet cables.
- Internet **once**, to build the images. The event itself needs none.

**Linux only.** Docker Desktop on Windows or Mac runs containers in a virtual
machine that cannot reach the laptop's real Ethernet port, so the `lan`
container waits and does nothing, and the Chromebooks get no addresses. Making
Windows the event server would take manual setup that has never been tested
([../guides/RUN_WITH_DOCKER.md](../guides/RUN_WITH_DOCKER.md#part-4-the-event-server-linux-only)
says what and why). Windows and Mac are for the practice server and the
checks.

## Start it

From a checkout of this repository:

```sh
ip link                                   # find the Ethernet port: enp3s0, eth0, enx...
cp docker.env.example docker.env
# edit docker.env: LAN_INTERFACE=<that port>, and the API keys
sudo docker compose up -d --build
```

The first build compiles everything and takes about 10 minutes. Later builds
reuse what they can.

Cable the port to the switch, then check:

```sh
sudo docker compose ps                    # tealteam "healthy", lan "running"
sudo docker compose logs lan              # says "lan: ready."
curl http://localhost/health
```

`docker compose logs lan` shows each device's address as it is handed out
(`DHCPACK(enp3s0) 10.101.0.66 ...`). On a Chromebook on the switch, open
**http://tealteam.local/**. If the name does not work, use
**http://10.101.0.1/**. **The first account made is the admin**, so make
yours first.

### What `lan` does to the laptop

It runs on the laptop's own network with extra permissions, and talks to the
laptop's NetworkManager and Avahi (the program that answers `.local` names).
While it runs:

- **The address.** If NetworkManager manages the port (most Linux laptops), it
  adds and brings up a profile named `tealteam-lan-docker`: 10.101.0.1, never
  a default route, no autoconnect. Otherwise it sets the address directly. If
  the cable comes out and goes back in, the address is back within 5 seconds.
- **The firewall.** It lets address requests (port 67), name lookups (53) and
  `.local` lookups (5353) in on that port, with rules labelled
  `tealteam-lan`. **firewalld** (Fedora) is not covered: there, run
  `sudo firewall-cmd --zone=trusted --add-interface=<port>` once.
- **The name.** It publishes `tealteam.local → 10.101.0.1` through the
  laptop's Avahi, or runs its own if the laptop has none.

`docker compose stop` takes all three away again.

**It refuses a port that is already on another network** (one with an
address of its own, or the laptop's internet route), so it never hands out
addresses on a school or home network. It refuses a Wi-Fi port too: the event
network is wired only.

## HTTPS

The server makes its own certificate authority (CA) on first start and keeps
it in the volume (`/data/tls`). Each device trusts it once, from
`http://tealteam.local/ca.crt`; the steps for Chromebooks, Android and iPhone
are in [../guides/EVENT_SETUP.md](../guides/EVENT_SETUP.md#part-4-trust-the-server-on-each-device).
After that, use **https://tealteam.local/**. Plain `http://` always works
too; HTTPS is what lets a device keep pages to read away from the server.

The certificate covers `tealteam.local`, `tealteam`, `10.101.0.1`,
`localhost` and anything in `TLS_NAMES`. If the volume is deleted, a new CA is
made and every device has to trust it again, so keep a copy of `/data/tls`.

## Day-to-day commands

Run these in the checkout, with `sudo` if your user is not in the `docker`
group.

| Task | Command |
| --- | --- |
| Start / stop | `docker compose up -d` / `docker compose stop` |
| Restart the server | `docker compose restart tealteam` |
| See addresses handed out and network problems | `docker compose logs -f lan` |
| Follow the server's log | `docker compose logs -f tealteam` |
| Back up now, into the volume's backups folder | `docker compose exec tealteam tt-web backup /data/backups` |
| Check the newest backup restores | `docker compose exec tealteam tt-web check-backup` |
| Copy the backups out (to a USB stick, say) | `docker compose cp tealteam:/data/backups <stick folder>` |
| Copy the certificate authority out | `docker compose cp tealteam:/data/tls <stick folder>` |
| Load the season's FIRST and TBA data (at the shop, with internet) | `docker compose exec tealteam tt-web bulk-load` |
| Check the season file built into this program | `docker compose exec tealteam tt-web check-season` |
| Upgrade after `git pull` | `docker compose up -d --build` (data is kept) |

The server takes a snapshot every 10 minutes into `/data/backups` and keeps a
day of them. They live in the same volume as the database, so copy them off
the laptop before and during the event.

`tt-web backup` with no folder uses `BACKUP_COPY_TO`, which the Docker setup
does not set, so always name the folder.

## Preparing an event

`deploy/event/prep-event.sh` makes accounts, checks the schedule and hands out
robots, over HTTP, as a person would in the browser. Run it from the checkout
on the laptop:

```sh
cp deploy/profiles/frc-standard.env deploy/profiles/our-event.env   # edit the PREP_ lines
deploy/event/prep-event.sh deploy/profiles/our-event.env --url http://127.0.0.1:8080
```

The server's settings go in `docker.env`, not in the profile.

## Data

Everything lives in the `tealteam-data` volume:

```
/data/tealteam.db     the database (plus -wal and -shm files while it runs)
/data/backups/        10-minute snapshots
/data/tls/            the certificate authority and the server certificate
```

`docker compose down` keeps the volume. **`docker compose down -v` deletes
it, and the event's scouting with it. Never run it without a backup and the
maintainer's say-so.**

To put a backup back: check it, stop the server, move the old database **and
its `-wal` and `-shm` files** aside together (a leftover `-wal` file would be
replayed into the restored one), copy the snapshot in, and start again:

```sh
docker compose exec tealteam tt-web check-backup /data/backups/<file>.db   # first, while it runs
docker compose stop
docker compose run --rm --entrypoint sh tealteam -c \
  'old=/data/replaced-$(date +%H%M); mkdir "$old" && mv /data/tealteam.db* "$old"/ && cp /data/backups/<file>.db /data/tealteam.db'
docker compose start
```

A backup from outside the volume goes in first with
`docker compose cp <file>.db tealteam:/data/backups/`.

## Limits

- **One laptop.** There is no cloud. The container is the event's only
  server.
- **Ports 80 and 443 must be free on the laptop.** Another web server on them
  stops `docker compose up`.
- **No internet at the event, on purpose.** Load FIRST and TBA data at the
  shop with the laptop's own internet.
- **Do not run another DHCP server** (a program that hands out addresses) on
  the same Ethernet port.
