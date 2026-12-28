# Routing: DGNA and talkgroup pools

Two pages of the dashboard (new UI):

- **DGNA & Radio actions** (sidebar **Infrastructure**): assign a group to
  several radios at once with DGNA, and send commands for one radio (kick,
  clear emergency, live SDS, ambience listening). Seeing it needs the right
  *DGNA & Radio actions: view*, sending *DGNA & Radio actions: send*
  (Server settings → Users; admins have both).
- **Routing**: connect talkgroups inside the server (talkgroup pools, linked
  talkgroups, managed talkgroups). Changing anything needs an admin login.

## DGNA to several radios

The table lists every radio registered on this server: ISSI, station and
cell, the groups Brew knows for it, the groups the station reported (with
names) and the last DGNA answer.

1. Tick the radios (or the box in the header for all of them).
2. Enter the **GSSI** and, if you like, a **group name** (up to 15
   characters; the radio shows it).
3. Choose **Assign** or **Remove**, and the attachment mode (0 to 5; leave it
   at 0 unless you need another one).
4. Press **Send**.

Each radio's command goes over the control channel to the Basestation it
registered on last. That needs:

- the Basestation's `[telemetry]` link, so the server knows which station the
  radio is on, and
- its `[control]` link, which carries the command.

A station without telemetry (the TETRA app logged in as a Basestation) is
found through its Brew login instead: the command goes to the control
connection with the same login name as the Brew login the radio registered
through. With only one control connection the command goes there. A radio that cannot
be reached shows the reason right away; the radio's own answer arrives over
telemetry and shows in the **Last DGNA** column (for example "assigned 2329"
or "rejected 2329" with the station's reason).

DGNA reaches radios only. App and console terminals are listed but cannot be
selected; the app logged in as a Basestation with its control channel on can
(it applies the group at once and reports it back with `dgna-report`). It
takes no other radio command.

## Groups assigned by DGNA

The card **Assigned by DGNA** lists every group given to a radio by DGNA, so
it can be taken back later: ISSI, group (with the name the radio shows),
the station that reported it, where it was given (**Server** with the
dashboard user, or **Station** for the station's own dashboard) and when.
The list is kept across a restart of the server (`<storage path>.dgna`, JSON;
in memory only with `[storage] enabled = false`).

- **Remove** sends the DGNA remove to the station the radio is registered
  on now (as *Remove* in the card above). The entry goes away when the
  station reports the remove.
- **Forget** drops the entry here only; nothing goes to the radio. For a
  radio that no longer has the group (reprogrammed, gone).

Stations report the assignments over their control channel (FlowStation
`[command]`, v0.5.19 or newer); no telemetry is needed for this list. Older
stations send nothing, their DGNA shows only in the card above.

The server offers `dgna-report` in `X-Brew-Extensions` of the control
channel (and of the Brew connection, for the station's Server features
list) whenever `[control] enabled = true`. A station that sees it sends,
over the control channel (same JSON as the other control messages):

- `{"DgnaChanged": {"issi": 2001, "gssi": 91, "mnemonic": "Ops", "attachment_mode": 0, "assigned": true}}`
  for every assign or remove that goes into the station's DGNA registry,
  from this server or from the station's dashboard (`mnemonic` null and
  `attachment_mode` 0 for a remove), and
- `{"DgnaGroups": {"groups": [{"issi": 2001, "gssi": 91, "mnemonic": "Ops", "attachment_mode": 0}]}}`
  once after each connect: every group the station remembers. The server
  only adds from it (a station forgets radios over its own restart), it
  never removes.

A report counts as coming from this server when this server sent the same
DGNA to that radio in the two minutes before. A remove reported by any
station takes the entry away. Nothing changes on the air interface.

HTTP API: `GET /api/dgna/assignments` (page DGNA & Radio actions),
`POST /api/dgna/forget` `{"issi": 2001, "gssi": 91}` (right DGNA & Radio
actions: send).

## Radio actions

Pick the station, then: **Kick radio** (takes the ISSI off the station),
**Clear emergency** (an ISSI is ended wherever the radio or app is, like
*End emergency* in the red ribbon; 0 = every emergency on the station), **Add / Clear live
SDS**, **Ambience listen** / **Stop** (the radio keys its microphone, with
indication; needs station support). Each goes over the station's control
connection. Restart and shut down of a station are on Fleet Control; only
stations that do not use Fleet Control show them here.

## Talkgroup pools

A pool connects talkgroups: a call on one of them is played 1:1 on the others,
with voice and the end of each over.

```toml
[[talkgroup_pools]]
name = "Region East"
enabled = true
both_ways = true              # false: only calls on the first group are copied
groups = [2321, 2323, 2324, 2329, 264]
```

- **Name:** shown on the page and on the calls. Up to 40 characters, unique.
- **Groups:** at least two, each 1 to 16777215, no group twice.
- **Direction:** `both_ways = true` copies a call on any of the groups to all
  the others. `both_ways = false` copies only calls on the **first** group to
  the others; calls on the others stay on their own group.
- **On/off:** `enabled = false` keeps the pool but does nothing.

- **Schedule (optional):** time windows in which the pool switches. Outside
  them the pool waits, as if switched off, and comes back by itself.

  ```toml
  [[talkgroup_pools]]
  name = "Wednesday net"
  groups = [2321, 9]
  timezone = "Europe/Vienna"    # IANA name; without it the times are UTC

  [[talkgroup_pools.schedule]]
  days = ["wed"]                # mon tue wed thu fri sat sun; none = every day
  from = "20:00"
  to = "21:00"                  # at or before `from`: ends on the next day
  ```

  Several windows are allowed. The times are wall-clock times of the time
  zone, so they follow daylight saving time; the time zone data is built into
  the server. `enabled = false` keeps the pool off at all times. The schedule
  never changes the config file. A call that is running when a window ends
  keeps its copies until it ends. The page shows such a pool as "waiting"
  with the time it switches on.
  In the pool editor: **Add time window**, pick the days, set the times.

On the page every pool has a switch, **Edit** and **Delete**; **New pool**
adds one. A change applies at once and is written to the config file without
a restart. Calls that are already running keep their copies until they end.

### Behaviour

- The copy of a call ("leg") uses its own call identifier on each target
  group, with the talker's ISSI and priority. Stations on a target group see
  an ordinary group call.
- A target group that already has its own call is not interrupted. The pool
  waits until that over ends and joins it then; the page shows the group as
  "waiting".
- A leg never starts further legs, so pools that share a group do not loop.
  A group in two pools gets the copy once.
- When the talker's over ends, all its legs end too.
- Pool legs are not sent to federation peers; the original call goes there as
  before.
- Without `[[talkgroup_pools]]` nothing changes: the server routes as it did.
- A pool can also hold groups of other Brew networks (`remote`): a bridge
  across networks. See [Multi-Network.md](Multi-Network.md).

## Choosing the dashboard

The redesigned dashboard is the default. To keep the classic one at `/`:

```toml
[dashboard]
legacy_ui = true
```

Both stay reachable either way: the classic dashboard under `/classic`, the
new one under `/ui`.

## Logins and the config file

Two more pages of the new dashboard, both for admins:

- **Infrastructure -> Accounts:** the logins Basestations and terminals connect with.
  One login can be on Brew (the station's or terminal's number, 1 to 7
  digits), telemetry and control at once. Changes apply to the next
  connection without a restart and are written to the config file;
  connections already up stay until they reconnect. Adding the first
  telemetry or control login turns the login on for that listener: stations
  without one are refused from then on. Each login can have an info text
  (sysop, relay callsign) and a position; both are the login's
  `[bts_locations]` entry, so the position is the map's static fallback.
  The Login / Info switch shows the info in place of the number.
- **Monitor -> Directory:** names for radios (ISSI) and groups (GSSI), shown
  next to the number on every page; Radios / Groups switches the list. A
  name a radio reports for one of its groups comes before the directory's. Add one by one or import a pasted list, one ISSI and name per
  line (`2320972, OE4SXM Sebastian`; `;`, tab or space work too, `#` lines
  and a header line are skipped). A wrong line stops the import and nothing
  changes. Stored in the config file:

  ```toml
  [issi_names]
  "2320972" = "OE4SXM Sebastian"

  [gssi_names]
  "2321" = "District North"
  ```

  An ISSI's dialog also sets the **type** of the number as a login: *Auto*
  (the default: as it logs in, Basestation mode = station, Terminal mode =
  terminal), *Terminal* (an app or console) or *Bridge*. The same choice is in
  the login's dialog on the Accounts page and behind *Change* on Stations &
  Cells. Radios and Stations & Cells list Terminal logins, and Basestation
  logins set to Terminal or Bridge, as **Terminals & bridges** with their
  type; such a Basestation login, and the radios registered through it, leave
  the station lists (Stations, the station count in the header, the map).
  Only the dashboard changes, never how the server treats the connection. Auto
  is not stored:

  ```toml
  [issi_kinds]
  "2321100" = "bridge"
  "9100232" = "bridge"     # logs in as Basestation, listed as a bridge
  "1000009" = "terminal"
  ```

  An older server reads `"terminal"` as its default (Terminal) and ignores it
  for Basestation logins.

  **Access** (Groups list) decides who may use a group: *Open* (no list),
  *Only these* (allow list: only the listed ISSIs) or *Block these* (everyone
  but the listed ISSIs). One list per group, the switch decides what it
  means. The server records an affiliation only for an admitted radio and
  drops a group call from any other; emergency calls always pass. A radio
  that is not admitted therefore neither talks on the group across the
  network nor pulls the group's calls to its station, and a pool does not
  copy its calls to that group. Changing the list drops the affiliations it
  no longer admits; opening it again takes effect when the radios affiliate
  again.

  **Talk** decides who may press PTT on the group: *Everyone*, *Only
  these* (only the listed ISSIs get the floor, everyone else on the group
  listens; `talk_issis`), *Not these* (the listed ISSIs listen only;
  `rx_only` with `rx_only_issis`) or *Nobody* (listen only for all;
  `rx_only` with an empty list). A listener is admitted (it may attach and
  hears the calls) but the server drops its group calls, so it gets no
  floor. Talking needs both: admitted by Access and allowed by Talk. With
  *Only these* under Access, listed talkers or listeners missing from the
  allow list are added to it on save.

  ISSIs are entered as chips: type an ISSI, or a call sign or name (two
  characters or more) and pick from the radios found in the Directory and
  the call sign database; a call sign with several radios offers all of
  them at once.

  **ISSI groups** (Directory, tab *ISSI groups*) are named lists of radios,
  for example `TMOAut_Team`. Type the name into the Access or Talk list of a
  talkgroup instead of every single ISSI; single ISSIs can stand next to it.
  Changing an ISSI group changes every talkgroup that names it at once
  (radios that are no longer admitted lose the affiliation). A group needs
  at least one radio, and it cannot be deleted while a talkgroup names it;
  renaming it renames it there too. The entries of the WAP pages take ISSI
  groups the same way (see [WAP.md](WAP.md), *Who sees what*). Names: 1 to 32 letters, digits, `_` and
  `-`, with at least one letter. Basestations get the ISSIs written out
  (`SERVICE_GROUP_ACCESS` is unchanged), so every FlowStation with
  `group-access` works with them.

  A Basestation that announces the `group-access` capability (FlowStation)
  gets the lists live and refuses on the air itself: the attachment of a
  group the radio may not use, the call set-up and the request to talk of a
  radio that may not talk (see [Brew-Extensions.md](Brew-Extensions.md),
  section 12). On any other Basestation the radio can still attach and talk
  locally (base Brew has no message to refuse it), and it hears a call that
  reaches its station for other members.

  ```toml
  [group_access."2321"]
  mode = "allow"            # or "block"
  issis = [2320972, 2321100]
  rx_only = true            # optional
  rx_only_issis = [2321100] # optional, empty = everyone listens only
  talk_issis = [2320972]    # optional: only these may talk (instead of rx_only)
  issi_groups = ["TMOAut_Team"]   # optional: ISSI groups counted into issis
  talk_groups = ["Leitstelle"]    # optional: ... into talk_issis
  rx_only_groups = []             # optional: ... into rx_only_issis

  [issi_groups]
  TMOAut_Team = [2320972, 2320973, 2320856]
  Leitstelle = [232888]
  ```

  Unnamed groups radios are on can be hidden from the Directory with ✕
  (display only, filter "Hidden", `[talkgroups] hidden`).
- **Managed talkgroups** (Routing page, a card that folds to a thin bar:
  folded while off, open while on, foldable either way): a closed set of
  groups. Switched on, radios may only use allowed groups: the ones in the
  card's list, every group of a talkgroup pool or linked talkgroup, and
  every group with the access *Only these* (only its ISSIs may use it
  anyway); these are listed as *automatic*. Each row shows the access
  badges of the group (*Only N ISSIs*, *N blocked*, *N may talk*, *RX only*), and *Edit*
  (group with rules) or *Rules* (open group) opens the same dialog as on the
  Directory page. The server records no affiliation to any other
  group and drops its group calls (emergency calls pass); radios already on
  such a group are dropped from it, and a FlowStation with `group-access`
  refuses the attachment on the air. Switched off, every group is open and
  the list is kept, so it can be prepared first. A group is allowed by GSSI
  with an optional name (written to the Directory), or with *+ Allow* from
  *Saved TGs on server*: the groups the server knows (a Directory name or
  access entry, in use now, or refused since the start) that are not allowed
  yet. A Directory name, a block list or RX only alone does not allow a
  group.

  ```toml
  [talkgroups]
  managed = true
  allowed = [9, 232, 2321]
  hidden = [4000]   # hidden from the Directory page
  ```
- **System -> Config file:** the whole config file. Save checks it and
  applies it with a restart (running calls drop, stations reconnect, you sign
  in again).
