# Event setup: the laptop server, from zero to event day

For someone who is not a developer. Each part is a checklist. Do Parts 1 to 6
at the shop, where there is internet. The event itself has none.

> **Not tried yet. Do this first.** The Docker setup below has never been
> built since it was brought to this code, and the whole thing has never been
> tried on the real event laptop, Chromebooks or phones. Before you rely on
> it, do one full rehearsal at the shop: Parts 1 to 6, then a pretend event
> with real scouts. Fix this guide wherever it turns out to be wrong.

## Prompt to give your AI assistant

```
I am getting the TealTeam laptop server ready for an event: ____ (event name
and date). Follow docs/guides/EVENT_SETUP.md with me, one part at a time. I am
not a programmer: explain each step in plain words, tell me exactly what to
type or click, and ask before you change anything on the server laptop or its
database. At the end tell me which checklist items are done and which are not.
```

## Words used here

| Word | Meaning |
| --- | --- |
| **Server** | The laptop that runs TealTeam. Every other device talks to it. |
| **Docker** | A program that runs TealTeam in a sealed box called a **container**. |
| **Switch** | A box with many Ethernet sockets. Every device plugs into it by cable. |
| **Ethernet adapter** | A small USB-C plug with an Ethernet socket, for devices with none. |
| **Terminal** | The window on the laptop where you type commands. |
| **`docker.env`** | A text file of settings for the server (API keys, which Ethernet port). Secret. |
| **CA certificate** | The file that lets devices trust the server's HTTPS (the padlock). Each device trusts it once. |
| **Backup** | A copy of the database file. The server makes one every 10 minutes by itself. |

## Rules that never change

- **No Wi-Fi, hotspot, Bluetooth or phone tether for event data.** Cables and
  the switch only. Turn Wi-Fi off on every Chromebook and phone on the switch.
- The server has **no internet at the event**. Load the event's data at the
  shop.
- Never paste `docker.env`, an API key, or the CA folder into chat, git or a
  document.
- Never run `docker compose down -v`: it deletes the database.

## Kit list

- [ ] The server laptop and its charger
- [ ] Network switch and its power supply
- [ ] One flat Ethernet cable per Chromebook, one for the laptop, two spares
- [ ] USB-C Ethernet adapters: one per Chromebook that needs one, one for the laptop if it has no Ethernet port, and the phones' adapters
- [ ] Chromebooks, charged, with chargers
- [ ] Power strip and extension cord
- [ ] Gaff tape for cable runs
- [ ] USB stick for backups, with a copy of the CA folder on it
- [ ] Printed: one Chromebook card per Chromebook (`deploy/laptop/CHROMEBOOK_CARD.md`), the sign-in sheet, a stack of paper scouting sheets (Part 3)

## Part 1. Set up the server laptop (once per season)

The laptop runs **Linux** with **Docker Engine and the Compose plugin**. Which
Linux is up to you; nothing in TealTeam depends on it. It needs a wired
Ethernet port (or a USB Ethernet adapter) that is not its internet
connection.

**Not Windows or Mac.** They can run a practice server and the checks
([RUN_WITH_DOCKER.md](RUN_WITH_DOCKER.md)), but not the event server: Docker
there cannot reach the real Ethernet port, so the Chromebooks would get no
addresses.

1. Install Docker Engine and the Compose plugin. Check: `docker compose version`
   prints v2.24 or newer.
2. Get the code: `git clone` the TealTeam repository and `cd` into it.
3. Find the Ethernet port's name: `ip link` (it looks like `enp3s0`, `eth0` or
   `enx...`).
4. Make the settings file:
   ```sh
   cp docker.env.example docker.env
   ```
   Open `docker.env` and fill in:

   | Setting | Value |
   | --- | --- |
   | `LAN_INTERFACE` | the Ethernet port's name from step 3 |
   | `FIRST_API_USERNAME`, `FIRST_API_KEY` | from frc-events.firstinspires.org/services/API |
   | `TBA_AUTH_KEY` | from thebluealliance.com/account |
   | `FIRST_SEASON` | the year |
   | `FIRST_TEAM_NUMBER` | `10101` |

   Leave the database, port and folder settings alone: the container sets
   them. Every other setting is described in `.env.example`.
5. Build and start it (the first build takes about 10 minutes):
   ```sh
   sudo docker compose up -d --build
   ```
6. Cable the Ethernet port to the switch, then check:
   ```sh
   sudo docker compose ps          # tealteam "healthy", lan "running"
   sudo docker compose logs lan    # says "lan: ready."
   curl http://localhost/health    # says "storage":"ready"
   ```
7. On a Chromebook on the switch, open **http://tealteam.local/** (if that
   fails, **http://10.101.0.1/**). **Sign up first: the first account made is
   the admin.**
8. **Keep the certificate authority.** The server made one on first start.
   Copy it to the USB stick and keep it:
   ```sh
   sudo docker compose cp tealteam:/data/tls <the stick's folder>/tealteam-tls
   ```
   If the server's data is ever lost, every device has to trust a new
   certificate. Anyone with this folder could pretend to be a website to our
   devices, so treat it like a password.
9. **Restore drill:**
   ```sh
   sudo docker compose exec tealteam tt-web check-backup
   ```
   It restores the newest backup into a scratch database and says what is in
   it. (Wait 10 minutes after the first start, so there is a backup.)

More detail on what the containers do, and every command:
[../event/DOCKER.md](../event/DOCKER.md).

**Done when:** `docker compose ps` shows both containers up, a Chromebook on
the switch opens the page, and the restore drill worked.

## Part 2. Get the event ready (the week before, at the shop, with internet)

The laptop needs internet for this step only. It must be on a **different**
network connection from the event's Ethernet port.

1. **Load the event's data:**
   ```sh
   sudo docker compose exec tealteam tt-web bulk-load
   ```
   It pulls events, teams, the schedule and rankings, and prints counts per
   event. Check your event is listed with the matches you expect. Run it
   again the night before if the schedule might change.
2. **Accounts and robot assignments.** Copy `deploy/event/roster.example.csv`
   to your own file: one line per person with name, email, role (`scout`,
   `lead`, `coach` or `admin`) and team. Copy
   `deploy/profiles/frc-standard.env` to your own profile and set
   `PREP_ROSTER` to your roster file and `PREP_EVENT_CODE` to the event code.
   Then:
   ```sh
   deploy/event/prep-event.sh my-profile.env --url http://127.0.0.1:8080
   ```
   It asks for the admin's email and password, makes an account for everyone
   with a temporary password, sets roles, checks the schedule, hands out
   robots to the scouts, and writes a private sign-in sheet file. It is safe
   to run again.
3. Print the sign-in sheet, cut it into lines, then delete the file.

**Done when:** the lead scout's **Assignments** page says every upcoming robot
has a scout.

## Part 3. Print

- One **Chromebook card** per Chromebook: `deploy/laptop/CHROMEBOOK_CARD.md`.
- **Paper scouting sheets**, the backup if a Chromebook or the server fails:
  open **Help** in the app, then **The paper scouting sheet** (`/paper`). It
  asks what the season's form asks. Print a stack.

## Part 4. Trust the server on each device

Do this once per device, at the shop, on the switch. It turns on the padlock
(HTTPS). Scouting works without it over `http://`; phones need it to keep
pages to read away from the server.

**Chromebook:**

1. Open **http://tealteam.local/ca.crt**. It saves `tealteam-ca.crt` to
   Downloads.
2. Open `chrome://certificate-manager` (older ChromeOS: Settings, Privacy and
   security, Security, Manage certificates).
3. Under **Local certificates** (older: the **Authorities** tab), **Import**,
   pick `tealteam-ca.crt`.
4. Tick **Trust this certificate for identifying websites**, then OK. Without
   the tick the import does nothing.
5. Sign out of the Chromebook and back in.
6. Open **https://tealteam.local/**: no warning, a padlock.

**Android phone:** download it from the same address, then Settings, Security
(or Security & privacy), More security settings, Encryption & credentials,
Install a certificate, **CA certificate**, pick `tealteam-ca.crt`.

**iPhone:** open the address in Safari and allow the profile download. Then
Settings, **Profile Downloaded**, Install. Then Settings, General, About,
**Certificate Trust Settings**, turn on the TealTeam CA.

**The clock.** Certificates depend on the laptop's date and time. Check the
laptop's clock is right before the event.

## Part 5. Chromebooks

For each Chromebook (the card has the same steps in big type):

1. Ethernet adapter in, cable into the switch. Wait for the wired icon.
2. **Turn Wi-Fi off**: bottom right, click Wi-Fi, switch it off.
3. Trust the server (Part 4), then open **https://tealteam.local/**.
4. Bookmark it. Pin it: three-dot menu, **Cast, save and share**, **Create
   shortcut**, tick **Open as window**.
5. Sign in with the line from the sign-in sheet. Change the password on the
   **Account** page.
6. Clear old event data: open `chrome://settings/content/all`, search
   `tealteam`, delete.
7. Keep the screen on: Settings, Device, Power, **While charging: Keep display
   on**.

**Done when:** each Chromebook shows your name at the top of
https://tealteam.local/ with no warning.

## Part 6. Phones (drive team and strategy, read only)

Phones only read. They keep a copy of the pages to use away from the server.

1. Trust the server (Part 4).
2. Plug the phone into the switch with its Ethernet adapter. Turn Wi-Fi off.
3. Open **https://tealteam.local/**, sign in, and pick the event.
4. Open the **Account** page and wait until it says **Offline copy: N pages,
   saved** at a time just now. That copy holds home, help, every team's page,
   notes, Graph, Compare, My submissions, and (by role) the drive coach page,
   the pick list and rankings.
5. Unplug. Away from the server, a page shows **Saved copy from** a time at
   the top. Plug in again at any time to bring the copy up to date: opening
   any page does it.

Signing out empties the copy.

**Check before relying on phones:** nobody has yet tried an iPhone and an
Android phone on a wired adapter on a network with no internet. Try both at
the shop. If a phone refuses that network, tell the maintainer.

## The night before

- [ ] `bulk-load` run again; your event and its matches are in the counts
- [ ] `docker.env` has the keys and `LAN_INTERFACE`; restore drill done
- [ ] A backup and the CA folder are on the USB stick, and the stick is in the bag
- [ ] Sign-in sheet, Chromebook cards and paper sheets printed
- [ ] Every Chromebook charged, Wi-Fi off, bookmarked, signed in, old data cleared
- [ ] Phones have a fresh offline copy
- [ ] Laptop clock correct
- [ ] Everything on the kit list is packed

## At the venue

1. **Cables before power.** Laptop's Ethernet port to the switch. Each
   Chromebook to the switch. Tape cable runs flat.
2. **Power on:** switch first, then the laptop. Keep the laptop on its
   charger and stop it from sleeping.
3. In the checkout, start the server: `sudo docker compose up -d` (after
   `docker compose stop` at the last tear down, the containers do not start
   by themselves). Check: `sudo docker compose ps` (both up) and
   `sudo docker compose logs lan` (says `lan: ready.`).
4. One Chromebook opens **https://tealteam.local/** with a padlock. If not,
   use **http://10.101.0.1/**.
5. The lead scout signs in, picks the event, and checks the Assignments page.
6. No phone tether, Wi-Fi, hotspot or router. Ever.

## During the event

- **Scouts** press Save once per robot. If the server does not answer, the
  page says **Held on this device, not saved**, and the form sends itself
  when the server is back. If the server will not take a form, it says **Not
  saved** with **Open it to fix**.
- **Rankings** do not update by themselves (no internet). The lead scout uses
  **type the rankings in** on the Rankings page, copying the venue screen.
- **Phones** plug in between matches to update their copy, then leave.

## Between match blocks: back up to the USB stick

```sh
sudo docker compose exec tealteam tt-web backup /data/backups
sudo docker compose cp tealteam:/data/backups <the stick's folder>
```

The first line makes a fresh backup and checks it opens: wait for **"It is on
the disk."** and check the number of observations looks right. The second
copies every backup to the stick. Eject the stick before you pull it out.
(The server also backs itself up every 10 minutes; the stick is the copy that
leaves the building.)

## If something is wrong

| Problem | Do this |
| --- | --- |
| A Chromebook cannot open the page | Cable and adapter pushed in? Switch powered? Try **http://10.101.0.1/**. Try another cable. |
| No Chromebook can open the page | `sudo docker compose ps`. If a container is down: `sudo docker compose up -d`. Read `sudo docker compose logs lan`. |
| `lan` says the port is on another network | The laptop's Ethernet port is plugged into a school or home network. Unplug it from that, plug it into the event switch, and run `sudo docker compose up -d`. |
| Certificate warning on `https://` | Use **http://10.101.0.1/** for today. Trust the CA on that device later (Part 4). |
| **Held on this device, not saved** | The server did not answer. The form sends itself when it is back. Do not clear the browser's data. Tell the lead scout. |
| **Not saved** on a form | Press **Open it to fix**, fix it, save again. |
| The server stopped | `sudo docker compose restart tealteam`. Saved forms are safe on disk; held forms resend by themselves. |
| A Chromebook is broken | Use a paper sheet. Type it in later from a working Chromebook. |
| An inspector asks about wireless | There is none. Show them the switch and cables. |

## Tear down

1. Last backup to the USB stick (above), and eject it.
2. `sudo docker compose stop`, then shut the laptop down.
3. Unplug the switch. Count cables and adapters.

## After the event

- Keep the USB stick copy.
- To start the next event on a fresh database, ask the maintainer first, and
  make a backup. The first sign-up on a fresh database becomes the admin.

## Update the program

Never during an event.

1. Make a backup and copy it to the stick (above).
2. In the checkout: `git pull`.
3. `sudo docker compose up -d --build`. The database, backups and CA are kept;
   the server updates the database itself on start.
4. Open `/status` and check it says the database is ready.
