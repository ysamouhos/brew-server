<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/brew-server-logo-dark.svg">
    <img src="assets/logo/brew-server-logo-light.svg" alt="brew server" width="420">
  </picture>
</p>

# brew-server

Experimental Rust Brew core for linking two or more MidnightBlue Basestation or Flowstation TETRA base stations.

Reference spec from https://wiki.tetrapack.online/tetra/specifications/brew/

Related Projects: 

- Tetra BTS - https://github.com/Aitorrio/bost-flowstation

- Tetra Dispatch - https://github.com/ysamouhos/tetra-dispatch



**What's new:** see [CHANGELOG.md](CHANGELOG.md)

**Configuration and feature docs:** see the [wiki](https://github.com/ysamouhos/brew-server/wiki)

## Server name

The dashboard heading and the browser tab titles use the server name
(default "Tetra Network Monitor"). Set your own in the `[dashboard]` section
of the config:

```toml
[dashboard]
servername = "Tetra Network Monitor"
```

## Dashboard

The dashboard (port 9003) has a sidebar layout that follows the system's light
or dark mode (or a fixed one, from the account menu). Its **DGNA & Radio actions** page
sends DGNA to several radios at once and remembers the groups given by DGNA
(also on a station's own dashboard) so they can be taken back (and kick,
emergency clear, live SDS, ambience listening to one radio), and **Routing** manages talkgroup pools,
which connect talkgroups inside the server without a restart
([docs/Routing.md](docs/Routing.md)). **Telemetry** shows each station's
state, with graphs, latest values and alarms for Fleet Control stations. **Accounts** adds the logins of
Basestations and terminals (Brew, telemetry, control) without a restart, with
an info text and position per login, the **Directory** keeps names for ISSIs
and groups (`[issi_names]`, `[gssi_names]`), whether a login is listed as a
station, terminal or bridge (Auto / Terminal / Bridge, `[issi_kinds]`, also on
Accounts and Stations & Cells), and who may use a group (allow or
block list and RX only, `[group_access]`), and **Config file** edits the whole config
file. **Managed talkgroups** on the Routing page close the set of groups that
may be used (`[talkgroups]`). The optional **ham callsign database** names
radios without a Directory name from radioid.net `dmrid.dat`, fetched on
demand or daily (`[callsign_db]`; Directory names always come first). The
call and SDS history keeps 7 days and at most 2000 entries each by default
(`[storage] keep_days`, `max_calls`, `max_sds`), admins can clear it, and the
totals keep counting. Sign in with the Log in button top right, a login lasts 48 hours after its last use, also over a restart; HTTP Basic auth keeps working
too. To keep the classic dashboard at `/`:

```toml
[dashboard]
legacy_ui = true
```

**WAP pages** ([docs/WAP.md](docs/WAP.md)): the *WAP* page (Integrations) builds a menu
for the browser of the radios, with stations, radios, positions, the weather where
the radio is, own pages (HTML, XHTML or WML, with forms and pictures), own pictures and links, each open for all or only for listed ISSIs and ISSI groups. The stations load
it over the Brew port with their Brew login. Listed radios can also switch the
links to other networks (Multi Network) on and off there. The pages come in
colours with number keys or as text only (*Look of the pages*), and as WML for
radios with an old browser (*Page format for the radios*).

## Automatic station set-up

A station needs three connections to this server: Brew, telemetry and
control. With **Automatic station set-up** (Server settings) the answer to
its Brew login tells it the address and port of the other two, so only the
Brew server has to be entered on the station (FlowStation with
`link-announce`). Only logins released for that link on the **Accounts** page,
with the same password as on Brew, get the address; every other station is
told not to try. The address is always `wss://`. While none is saved, the
card proposes `telemetry.` and `control.` in front of the domain the dashboard
is opened at (`brew.example.org`: `telemetry.example.org` and
`control.example.org`); it counts once it is saved. Off until switched on;
stations and servers without the feature work as before
([docs/Brew-Extensions.md](docs/Brew-Extensions.md) 12n).

## Fleet Control

The **Fleet Control** page manages the Basestations (FlowStation) over the
existing control channel (`[control]`, WebSocket, works behind NAT, no new
port). A station takes part only after its own administrator switches Fleet
Control on; the others are not touched. Every function is announced as a
capability, so older stations and servers keep working.

- **Overview**: each managed station with software version, cells, RF state,
  health, and whether a newer version is on its update source.
- **Remote and live update**: check and update one, several or all stations,
  as a run with progress (one by one, in groups or all at once). A normal
  update keeps each station on its own repository and branch; a live update
  builds from the Updates repo of the server settings while the radio stays
  on.
- **Maintenance banner and restart**, from the server.
- **Station config**: read and change cells, neighbours, reselection values,
  Brew, telemetry, update source and single values of the config file (never
  passwords or keys), with a confirmation window, templates, bulk changes and
  neighbour suggestions.
- **Graphs and alarms**: CPU load, temperatures, ping, radios and calls as 24 h
  graphs; alarms (unreachable, SDR error, temperature, CPU load, missed pings)
  with acknowledge and a 90-day history. The server sets how often the
  stations report (5 to 60 s, default 60, `metrics-interval-v1`).
- **Change log and rights**: every action is logged with who did it; the rights
  "Fleet Control visibility" and "Fleet Control management" decide who sees and
  who acts.

Protocol and details: [docs/Fleet-Control.md](docs/Fleet-Control.md).

## Run directly

Requires a Rust toolchain and a C compiler (the vendored ACELP codec in
`third_party/tetra-codec/` is compiled by `build.rs`).

```bash
cargo run --release -- sample/brew-server.toml   # the example; copy and edit it for your own
```

## Run via Docker

```bash
docker compose up -d --build && sudo ./update.sh --install-button
```

The first part builds and starts the server in the background (`docker
compose logs -f` shows its log). The second part sets up the update button
on the host, so that the server can be updated and restarted from its
dashboard (*Server settings -> Software update*); it needs systemd on the
host. Leave it away if you do not want that; `docker compose up --build`
alone runs the server in the foreground as before.

**Already installed?** Run this once in the brew-server folder, or the
dashboard only shows "not set up" (see [How to update](#how-to-update)):

```bash
sudo ./update.sh --install-button
```

## How to update

Run the update script. It finds the install by itself (Docker Compose or
systemd), backs up your config and data, pulls the new version, builds it,
restarts the server and goes back to the old version if the new one does not
start:

```bash
cd /path/to/brew-server   # the folder you cloned
sudo ./update.sh
```

Your folder has no `update.sh` yet? Fetch it once:

```bash
cd /path/to/brew-server
curl -fsSLO https://raw.githubusercontent.com/ysamouhos/brew-server/main/update.sh
sudo bash update.sh
```

**Or update with a click.** Set up the helper once on the host:

```bash
sudo ./update.sh --install-button
```

`sudo ./update.sh` offers this by itself the first time you run it (Enter =
yes; a "no" is remembered).

From then on the dashboard does it: *Server settings -> Software update*
shows the running and the newest version with **Update now**, **Check now**
and **Restart server**, the menu shows a banner when an update is available,
and the red power button at the top restarts the server. For admins and
users with the right "Server update & restart".

What an update does, step by step:

1. **Shows what is new** and asks before it changes anything.
2. **Backs up** to `/var/backups/brew-server/<date-time>/`: the config file,
   every file you changed in the folder (for example `sample/brew-server.toml`
   or `docker-compose.yml`) and the server's data (call history, dashboard
   users, stunned radios, SMS queue, ...). The last 5 backups are kept.
3. **Pulls the new version.** The files you changed are put back exactly as
   they were, so there are no merge conflicts and your config stays yours. If
   the example config got new options, the script says where to read them.
4. **Builds and restarts**: `docker compose build` and `up -d`, or
   `cargo build --release` and `systemctl restart`. The old server keeps
   running during the build; calls drop only at the restart (a few seconds).
5. **Checks the health** of the new server (`/healthz`). If it does not come
   up, the old version, config and data are **restored automatically**.

Useful options (`./update.sh --help` lists all):

| Command | What it does |
| --- | --- |
| `sudo ./update.sh --check` | only show whether an update is available |
| `sudo ./update.sh --yes` | update without asking |
| `sudo ./update.sh --rollback` | go back to the newest backup (version, config, data) |
| `sudo ./update.sh --restart` | restart the server and check that it comes up |
| `sudo ./update.sh --install-button` | set up the update button of the dashboard |
| `sudo ./update.sh --add-source NAME URL [BRANCH]` | allow another repository to be chosen on the dashboard |

**Testing or developing? Add your own source.** The server updates from
where its folder was cloned. To run your own fork or a test branch, allow it
on the host under a name of your choice and switch to it:

```bash
sudo ./update.sh --add-source myfork https://github.com/YOU/brew-server.git my-branch
sudo ./update.sh --source myfork      # update from it now
sudo ./update.sh --list-sources       # what is allowed, and which one is followed
```

With the update button installed, the source is also chosen on the dashboard
(*Server settings -> Software update -> Source*). The source you chose stays
in use for later updates. `sudo ./update.sh --source default` goes back to
where the folder was cloned from.

Details, the other options and how the button works:
[docs/Software-Update.md](docs/Software-Update.md).

## Health check

```bash
curl http://127.0.0.1:9000/healthz
```

With `[ha]` enabled, the Brew `/healthz` answers only on the Active node; the
dashboard's `/healthz` (port 9003) answers on both, with the node's role.

## More documentation

- [Software update](docs/Software-Update.md) -- `update.sh`, the update and restart buttons of the dashboard, update sources
- [Reverse proxies](docs/Reverse-Proxy.md) -- show the real client addresses behind a proxy you trust (`[proxy].trusted_ips`, or Server settings → Reverse proxy)
- [Dashboard users](docs/Dashboard-Users.md) -- admins, users and Viewer, per-page rights, own passwords, the way back in when locked out
- [Coverage map](docs/Coverage.md) -- where radios were heard and how strongly, per station and cell, in dBFS or dBm
- [Blocked apps](docs/Blocked-Apps.md) -- keep an app off the server by its User-Agent, every version, with a honeypot
- [Roaming](docs/Roaming.md) -- kick stale registrations on old Basestations
- [Handover](docs/Handover.md) -- radios keep group and individual calls when they move between Basestations
- [Brew extensions](docs/Brew-Extensions.md) -- the protocol behind it, for other server and Basestation implementations
- [Fleet Control](docs/Fleet-Control.md) -- manage the Basestations from the server over the control channel (stations opt in; protocol, Fleet Manager, rights, change log)
- [Late entry](docs/Late-Entry.md) -- join running group calls mid-over
- [WAP pages](docs/WAP.md) -- stations, radios, positions with a map, the weather, own pages and own pictures in the browser of a radio, with rights per ISSI
- [Parrot](docs/Parrot.md) -- a number radios call to hear themselves back (individual call and group)
- [Routing](docs/Routing.md) -- DGNA to several radios, the list of groups given by DGNA, talkgroup pools
- [Multi Network](docs/Multi-Network.md) -- connect to other Brew networks and bridge talkgroups across them (tested on air with TetraPack, including visitors and migration)
- [ISSI blacklist](docs/ISSI-Blacklist.md)
- [ISSI allowlist](docs/ISSI-Allowlist.md) -- run a closed network: only listed ISSIs may communicate
- [Basestation locations](docs/Basestation-Locations.md)

## High availability

Two brew-servers can run as an active/standby pair sharing a virtual IP on
one LAN. See [docs/High-Availability.md](docs/High-Availability.md).

## Logo

The brew-server logo was designed by Sebastian OE4SXM
([sebastianmadl](https://github.com/sebastianmadl)). The files (light, dark,
favicon) are in [assets/logo/](assets/logo/).

## Credits

- Joaquin EA5GVK
- Sebastian OE4SXM ([sebastianmadl](https://github.com/sebastianmadl)) -- the brew-server logo, late entry, carrier registry, handover and individual calls between Basestations, the Brew extensions, dashboard redesign, Routing page and talkgroup pools, login and accounts pages, logins that last 48 hours, ISSI and GSSI directory, group access and RX only (`group-access`), WAP pages for radios (`/brew/wap/`, with maps, a language radios may choose, own pictures, larger pictures for radios that take them, two looks, WML for old radios and forms on own pages, own pages with pictures, entries linked to ISSI groups, the weather where the radio is, also to switch Multi Network), Multi Network (bridges to other networks, visitors, `issi-check`, `mni`), Fleet Control (managing the Basestations from the server), the end of a group call on every station when its owner hangs up (`group-release`), automatic station set-up (`link-announce`), the report interval set by the server (`metrics-interval-v1`), the reverse proxy card on Server settings
- David Harcus MM7FDM
- Christoph DG0TM ([dg0tm](https://github.com/dg0tm)) -- client addresses behind trusted reverse proxies
