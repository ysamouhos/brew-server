# Software update

Two ways to update a brew-server, both do the same work:

- on the host: `sudo ./update.sh`
- on the dashboard: *Server settings -> Software update*, after a one-time
  setup on the host.

Either way the script backs up the config and the data, pulls the new
version, builds it while the old server keeps running, restarts the server
and checks that it comes up. If it does not, the old version, config and data
are put back. Calls drop only at the restart (about two seconds in a test with
Docker Compose; the build itself takes a few minutes).

## The script

`update.sh` finds the install by itself:

| Install | How it is found | Build and restart |
| --- | --- | --- |
| Docker Compose | a container started with `docker compose` from a git checkout of brew-server | `docker compose build`, `up -d` |
| systemd | a unit `brew-server` (or `--service NAME`) whose binary, working directory or config is in a checkout, or `--dir PATH` | `cargo build --release`, the binary is copied to where the unit expects it (e.g. `/usr/local/bin`), `systemctl restart` |
| by hand | `--mode manual --dir PATH` | `cargo build --release`; you restart the server |

What is backed up, to `/var/backups/brew-server/<date-time>/` (the last 5 are
kept, `--keep N`):

- the config file,
- every tracked file you changed in the checkout (your copy of
  `sample/brew-server.toml`, `docker-compose.yml`, ...); after the pull they
  are put back as they were, with their modification time, so the update
  never stops at a merge conflict,
- the server's data: with Docker everything in `/var/lib/brew-server`, with
  systemd the files in the working directory and the ones the config names
  (call history, dashboard users, stunned radios, SMS queue, ...),
- the old image (Docker, tagged `brew-server-rollback:<date-time>`) or the
  old binaries (systemd), so going back needs no rebuild.

`sudo ./update.sh --rollback` goes back to the newest backup by hand,
`--list-backups` lists them.

The script only moves forward on the branch the checkout follows. A checkout
with own commits is left alone. A branch that was rewritten at the source
(force-push) is followed when the checkout has no commits of its own.

## The button on the dashboard

The server runs without rights on its host (in a container, or as a service
user), so it cannot rebuild or restart itself. A helper on the host does it.
Set it up once, on the host, in the brew-server folder:

```bash
sudo ./update.sh --install-button
```

A plain `sudo ./update.sh` started by hand offers this once at its end (Enter
= yes). A "no" is remembered in `/etc/brew-update/button-declined`, and it
does not ask with `--yes` or without a terminal.

This needs systemd on the host (also with Docker). It installs

- `brew-update.path` / `brew-update.service`: run a request from the dashboard,
- `brew-update-check.timer`: looks for a new version (interval set on the
  dashboard),

and writes `/etc/brew-update/`. `sudo ./update.sh --uninstall-button` removes
it again.

**Private repositories.** The helper runs without a terminal, so git cannot
ask for a login. `--install-button` looks for the stored git login that
reaches the source (in the home directory of root and of the user who called
`sudo`) and remembers where it found it; run it again after you changed the
login. If there is none it says so; then allow the source with a read token in
its URL (`--add-source NAME https://USER:TOKEN@github.com/OWNER/REPO.git
BRANCH`). `/etc/brew-update/sources` is readable by root only.

After that:

- **Server settings -> Software update** (a card that folds like the others)
  shows the running version, what is available and what is new, with
  **Update now**, **Check now** and **Restart server**, the check interval
  (off, 1, 6, 12 or 24 hours; default 6) and the log of the last run.
  While an update runs, the card shows the step it is at (fetching, backing
  up, building, restarting, checking) and a bar in %: the server reads it
  from the helper's log, the build part by the crates compiled so far against
  the packages in `Cargo.lock` (a guess, at most 97 % while it compiles,
  100 % once the build is done; restart and check run at 100 %). While a run goes, the log follows its newest line as long as it is
  scrolled to the bottom; afterwards it stays where you read it.
- **Banner in the menu**: "Update available" with the two versions, as soon
  as the host found a newer version. A click opens the card. While an update
  runs and when one failed, the banner says so.
- **Red power button** at the top right: restarts the server after a
  question.

Rights: admins, and users with the right **Server update & restart**
(`server_update`, *Server settings -> Dashboard users*; never Viewer). The
check interval and the source are for admins.

### Update sources

By default the server updates from the repository and branch its folder was
cloned from. More sources are allowed on the host only:

```bash
sudo ./update.sh --add-source NAME URL [BRANCH]   # e.g. --add-source upstream https://github.com/ysamouhos/brew-server main
sudo ./update.sh --list-sources
sudo ./update.sh --remove-source NAME
sudo ./update.sh --source NAME                    # update from it now
```

**Own sources for testing and development.** Whoever tests a change or
works on the code adds their own repository or branch as a source, under any
name (letters, digits, `.`, `-` and `_`):

```bash
sudo ./update.sh --add-source myfork https://github.com/YOU/brew-server.git my-branch
sudo ./update.sh --source myfork      # try your branch
sudo ./update.sh --source default     # and back to where the folder was cloned from
```

`default` is made by the first `--add-source`: the repository and branch the
folder followed until then.

The same repository can be added several times with different branches (for
example `stable` and `testing`). A private repository works with a read token
in the URL (`https://user:token@github.com/...`) or with an SSH key of root.
The source chosen last stays the one the server follows, also for the
automatic check and the update button. Every switch is a normal update: backup
first, health check after, and the old version comes back if the new one does
not start; `--rollback` returns to the version before.

The dashboard offers the allowed sources in a list; a URL cannot be typed
there. This is on purpose: the helper builds and runs what it pulls as root on
the host, so whoever may choose the repository owns the host. Credentials in a
URL (`https://user:token@...`) are never shown on the dashboard or in the log.

Changing the source does not install anything. The host looks at the new
source and the card shows what **Update now** would bring; that may be an
older or a different version.

### How server and helper talk

One directory, `brew-update/` in the server's working directory (with Docker
inside the `brew-server-data` volume):

| File | Written by | Content |
| --- | --- | --- |
| `request` | server | one word: `check`, `update` or `restart` |
| `settings.json` | server | `{"check_hours": 6, "source": "name"}` |
| `status.json` | helper | state of the last run, versions, what is new, the allowed sources |
| `log.txt` | helper | output of the last run |
| `notice.json` | script | the step an update or restart is at, for the stations (below) |

The helper takes nothing else from the server: an unknown word is ignored, an
interval must be a number, a source must be in the host's list. It writes its
two files as the owner of the directory, not as root.

HTTP API: `GET /api/update` (state), `POST /api/update` with
`{"action": "check" | "update" | "restart"}`, `POST /api/update/settings` with
`{"check_hours": 6, "source": "name"}` (admins).

## What the stations are told

An update or restart done with `update.sh` (by hand or with the button) is
announced to the Basestations that support it (Brew extension
`server-notice`, [Brew-Extensions.md](Brew-Extensions.md) section 12m):
"update running" when the build starts, "restarting" two seconds before the
server stops, and the result when it is back. FlowStation then posts one
Telegram message "Brew server update is running" instead of "backhaul
disconnected / connected" and edits it at the end with begin, end and how
long the connection was down, and shows a tile in its dashboard menu while
the update runs. A server restarted in another way (`docker restart`,
`systemctl restart`) announces nothing.

## Notes

- A container started with a plain `docker run` (no Compose) cannot be
  rebuilt by the script.
- High availability pair: update the Standby node first, then the Active one
  (see [High-Availability.md](High-Availability.md)). Restarting the Active
  node is a failover.
- Without systemd on the host there is no button; `sudo ./update.sh` works
  for Docker Compose all the same.
