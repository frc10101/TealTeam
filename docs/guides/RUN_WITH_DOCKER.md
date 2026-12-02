# Run TealTeam with Docker: practice server and checks, on Windows or Linux

This guide gets TealTeam running on your own computer, with fake data, so you
can click around or run the checks. There are two ways: with **Docker**
(nothing else to install) or **without Docker** (install Rust). The real event
server is different: it runs only on the Linux event laptop
([EVENT_SETUP.md](EVENT_SETUP.md)).

## Prompt to give your AI assistant

```
I want to run TealTeam on my own computer (Windows / Linux: ____). Follow
docs/guides/RUN_WITH_DOCKER.md with me one step at a time. I am not a
programmer: tell me exactly what to type or click, explain each step in plain
words, and never run anything on the event laptop or delete a Docker volume
without asking me.
```

## Words used here

| Word | Meaning |
| --- | --- |
| **Docker** | A program that runs other programs in sealed boxes. |
| **Container** | A sealed box that runs one program with everything it needs. |
| **Image** | The recipe, already cooked: what a container is started from. |
| **Volume** | Storage Docker keeps for a container. It survives stopping and rebuilding. |
| **Docker Desktop** | The Docker app for Windows and Mac. |
| **WSL 2** | Windows Subsystem for Linux: a small Linux that Windows runs inside. Docker Desktop uses it. |
| **Terminal** | The window where you type commands: PowerShell or Git Bash on Windows, Terminal on Linux. |
| **Practice server** | TealTeam on fake data, for trying things. Nothing in it is real. |
| **Checks** | `./check.sh`: the tests that say whether the code is safe to keep. |

## Which do I want?

| I want to... | Windows | Linux |
| --- | --- | --- |
| Click around on fake data | Docker: Part 2. Or without Docker: Part 5. | Same |
| Run the checks, with the browser tests | Docker: Part 3 (the only way on Windows) | Docker: Part 3. Or install chromium, node 20+ and sqlite3 and use Part 5. |
| Run the event server | **No** (see Part 4) | [EVENT_SETUP.md](EVENT_SETUP.md) |

On Linux, put `sudo` in front of every `docker` command below, unless you did
step 3 of the Linux install. On Windows, PowerShell and Git Bash both work for
`docker compose`. Use **Git Bash** for `./check.sh` without Docker.

## Part 1. Install Docker (once)

**Windows**

1. Install **Docker Desktop for Windows** from docker.com. It needs Windows 10
   or 11, 64-bit. When it asks, keep **Use WSL 2** ticked.
2. Restart if it asks. If it says WSL needs an update, open PowerShell and run
   `wsl --update`.
3. Start Docker Desktop from the Start menu. Wait until it says **Engine
   running**. It must be running whenever you use Docker.
4. In a terminal, run `docker compose version`. It should print v2.24 or newer.
5. Get the code: `git clone` the TealTeam repository, then `cd TealTeam`.
6. Do **Once on Windows: line endings** below.

**Linux**

1. Install **Docker Engine** and the **Compose plugin**. Use Docker's
   instructions for your Linux: docs.docker.com/engine/install.
2. Run `docker compose version`. It should print v2.24 or newer.
3. Optional: `sudo usermod -aG docker $USER`, then log out and in. After that
   you can leave out `sudo`.
4. Get the code: `git clone` the TealTeam repository, then `cd TealTeam`.

Docker downloads things the first time it builds (Rust, Debian packages,
Node). That needs the internet, at home or at the shop. Once built, nothing
here needs the internet.

### Once on Windows: line endings

Windows ends lines of text differently from Linux. The scripts that the
containers run must have the Linux kind. The file `.gitattributes` makes Git
write them that way, but a folder you cloned before that file existed needs
refreshing once.

**Warning: step 3 throws away every change you have not committed.** Do step 1
first, and stop if it is not clean.

In **Git Bash**, in the TealTeam folder:

1. Run `git status`. It must say `nothing to commit, working tree clean`. If it
   does not, commit your changes (or ask for help to save them) before going
   on.
2. Run `git rm -r --cached -q .`
3. Run `git reset --hard HEAD`
4. Check it worked: `git ls-files --eol -- '*.sh'`. Every line must show
   `w/lf`.

A fresh `git clone` made after this change needs none of this. If a check
says `$'\r': command not found` or `bash\r: No such file or directory`, do
these steps.

## Part 2. The practice server (Docker)

1. On Windows, start Docker Desktop (Part 1, step 3).
2. In the TealTeam folder, run
   `docker compose -f docker-compose.dev.yml up --build`.
   The first time takes about 10 minutes, because it compiles TealTeam. It is
   ready when it prints `DEV DATA: serving http://localhost:8080`.
3. Open **http://localhost:8080** in a browser on the same computer. Sign in
   with any account in the list it printed (for example `lead@dev.test`).
   The password is **`dev`**. Every page has an orange **DEV DATA** bar.
4. To stop it, press **Ctrl-C** in that window. Or run
   `docker compose -f docker-compose.dev.yml down` from another window. That
   stops it and keeps the data.
5. To start over with new fake data, stop it first, then run
   `docker compose -f docker-compose.dev.yml run --rm --service-ports practice --fresh`
6. After a `git pull`, run step 2 again. The `--build` makes it rebuild with
   the new code.

**Where the data lives.** In a Docker volume named
`tealteam-dev_practice-data`. In Docker Desktop, look in the **Volumes** tab.
On Linux, run `docker volume ls`. It is fake and safe to lose. It is separate
from the event server's volume `tealteam-data`, so practice can never touch
event data.

**Only this computer.** Other computers cannot open it. It is published on
127.0.0.1, which means "this computer". Port 8080 must be free: stop
`cargo run -- dev` or an event server on this computer first.

Done when: the page opens and you can sign in as `lead@dev.test`.

## Part 3. Run the checks (Docker)

1. Run `docker compose -f docker-compose.dev.yml run --rm check`. This is
   formatting, lint, every Rust test and the build. The first run builds the
   check image and compiles everything (15 to 30 minutes on Windows). Later
   runs reuse that work.
2. After you change a page, a script in `static/js/`, or `sw.js`, also run the
   browser tests:
   `docker compose -f docker-compose.dev.yml run --rm check --browser`
3. Read the end of the output. `All checks passed.` means done. If not, the
   last lines say which step failed.

Notes:

- It checks the code in your folder as it is now, including changes you have
  not committed.
- Its build is kept in Docker volumes, not in your folder. If something odd
  happens after you switch between copies of the code, delete the volume
  `tealteam-dev_check-target` (Docker Desktop: Volumes tab). It is only a
  build and is made again.
- After the check image's recipe changes (`deploy/docker/check/Dockerfile`),
  add `--build` once:
  `docker compose -f docker-compose.dev.yml run --build --rm check`

## Part 4. The event server: Linux only

The event server runs on the **Linux** event laptop, with
`docker compose up -d --build` and the steps in
[EVENT_SETUP.md](EVENT_SETUP.md). **Windows (and Mac) are for the practice
server and the checks only.**

Why not Windows? It could be done only with a lot of manual work. Docker
Desktop runs containers inside a small virtual machine (a computer pretending
to be another computer). That virtual machine cannot reach the laptop's real
Ethernet port. So the `lan` container cannot hand out addresses to the
Chromebooks or answer `tealteam.local`. To make Windows work, someone would
have to:

- give the Windows laptop a fixed address by hand;
- add a wired-only box that hands out addresses (or set a fixed address on
  every Chromebook and phone);
- open the right ports in the Windows firewall;
- make the HTTPS certificate cover that address;
- hold off Windows Update during the event.

None of that is tested. So Linux is the supported event server.

Do not start the event server (`docker compose up` without
`-f docker-compose.dev.yml`) on your Windows PC.

## Part 5. Without Docker

**Windows**

1. Install Rust with **rustup** (rustup.rs). It asks to install the Visual
   Studio C++ Build Tools: say yes.
2. Install **Git for Windows**. It includes Git Bash.
3. In Git Bash, in the TealTeam folder, run `cargo run -- dev`. Open
   http://localhost:8080 and use the password `dev`. `cargo run -- dev --fresh`
   starts over. Ctrl-C stops it.
4. For the checks, run `./check.sh`. The browser tests (`--browser`) need
   chromium, node 20+ and sqlite3. That is not a Windows setup we use, so use
   Part 3 for those.

**Linux**

1. Install Rust with rustup (the `curl ... | sh` line on rustup.rs) and the
   build tools (`build-essential`, or your Linux's version).
2. Run `cargo run -- dev`.
3. Run `./check.sh`. For `./check.sh --browser`, install `chromium`, `nodejs`
   (20 or newer) and `sqlite3` from your Linux's packages, or use Part 3.

The data is in the `dev-data` folder in your copy of the code (it is not in
git). The file `rust-toolchain.toml` picks the Rust version by itself. For the
accounts and what is checked, see
[../dev/DEV_ENVIRONMENT.md](../dev/DEV_ENVIRONMENT.md).

## When something goes wrong

| Problem | What to do |
| --- | --- |
| `Cannot connect to the Docker daemon`, or a "pipe not found" error | Start Docker Desktop and wait for **Engine running**. On Linux: `sudo systemctl start docker`. |
| `port is already allocated` | Something else uses port 8080. Stop `cargo run -- dev`, another practice server, or the event server. |
| `$'\r': command not found` | Do **Once on Windows: line endings**. |
| `permission denied` on Linux | Put `sudo` in front, or join the `docker` group (Part 1, Linux step 3). |
| `dev refuses to run with TEALTEAM_ENV=prod` | You ran `dev` in the event setup. Use `-f docker-compose.dev.yml`. |
| Browser tests: chromium crashed | Run `docker compose -f docker-compose.dev.yml run --build --rm check --browser` once, to rebuild the check image. |

Never run `docker compose down -v` on the event laptop. It deletes the event
database.
