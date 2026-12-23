# WAP pages

Radios with a WAP browser can open pages of this server: the stations of the
network, the registered radios, their positions, your own pages and links to
web sites.

## How it works

```
radio  --packet data-->  Basestation (WAP gateway)  --HTTPS-->  brew-server /brew/wap/
```

- The radio calls the address of the WAP gateway of its station, as before
  (default `http://10.0.0.1:9200/`). Nothing changes on the radio.
- The station loads the page from this server, on the port of the Brew login.
  No other port and no other domain are needed.
- The station logs in with its Brew login (HTTP digest) and names the radio
  that asks. A request without a login of this server gets nothing.
- With `[auth] enabled = false` there are no logins, so the pages stay closed.

The Basestation needs Bost FlowStation v0.8.22 or newer: page **WAP/Packet
data**, choice **Brew server**.

It can also be set from this server: **Fleet Control > Edit**, card **WAP /
packet data**, with the switch of the gateway, the page on the radios (status
page, Brew server or Custom URL) and the web address.

The connection is protected in the same way as the Brew link itself: use TLS
if the pages should not be readable on the way.

## The menu

Dashboard: **WAP**, under Integrations (admins only). *Title on the radio* is the
first line of the menu, `Brew-Server` unless you change it. Changes apply at once and
are written to the config file.

| Entry | Shows |
| --- | --- |
| Stations | every station with the number of its radios, or offline; with its location also distance and direction |
| Radios | registered radios and terminals with call sign, station and groups |
| Positions | last GPS position with its age, and distance and direction from the asking radio |
| Multi Network | the links to other networks, to switch them on and off (see below) |
| Picture test | small pictures in several formats and widths, to see what a radio can draw; needs Bost FlowStation v0.8.23 or newer |
| Own page | HTML that you type or upload, at most 32 KB; text and links arrive on the radio |
| Link | another web site; the station loads it without the Brew login |

`<` and `>` next to a name lead to the entry before and after it in the list.
*Map* below a position and below the location of a station shows the area around
it, *Streets* a closer one. The server loads the map from OpenStreetMap, draws
it in few colours and cuts it into PNG pictures of at most 541 octets, because a
radio gets no more in one answer. OpenStreetMap sees which area is asked for,
not for whom. The server keeps the map for a week in memory. The switch is *Map*
in the settings of the page. The station needs Bost FlowStation v0.8.23 or newer.

*Look of the map* in the same settings, for all radios. More pictures take
longer on air:

| Look | `map_look` | Pictures |
| --- | --- | --- |
| Black and white | `black-white` | 1 to 5 |
| Shades of grey (default) | `grey` | about 4 to 10 |
| 4 colours: black, grey, green, white | `colours-4` | about 3 to 9 |
| 8 colours, with water and a red mark | `colours-8` | about 5 to 11 |

With eight or more pictures the links are on a second page (`>>`).

The location of a station is the one it reports, else the one on **Accounts**,
else the one in its config in Fleet Control.

Bridges are left out everywhere: logins and numbers of the type *Bridge* (set on
**Stations & Cells** or in the **Directory**), what is registered over such a
login, and links of other brew-servers. A login of the type *Terminal* is not
listed as a station, its radios are shown.

A station that is offline is listed when it has a location in the settings or
was seen in the telemetry since the server started.

**On the radio** next to the menu shows the pages as a radio sees them. Enter
its ISSI under *Seen by* to check its rights.

## Switching networks from a radio

An entry of the kind *Multi Network* lists every network by name. Each one shows its status with *On* and *Off*. The change
is made after the question is answered with *Yes*, applies at once and is
written to the config file, as on the *Multi Network* page.

- The main switch of Multi Network is only on the dashboard. While it is off, the
  radio shows that.
- Only listed ISSIs can use it. It cannot be opened for all radios.
- Each question works once and for five minutes, only for the radio that was
  asked. Loading a page again never switches anything.
- *Off* closes the link to that network for everybody on this server.
- The server log names the ISSI, the network and the new state.
- In the preview on the dashboard nothing is switched.

## Who sees what

Each entry is open for all radios or only for the listed ISSIs. An entry that
is closed for a radio is missing in its menu, and its address answers with 403.

- *Positions* is closed until you open it.
- The number of a radio counts only when it is registered over the login of the
  station that asks.
- An ISSI can be copied to another radio. Only authentication at the station
  protects against that.

## Config file

```toml
[wap]
enabled = true
title = "Brew-Server"         # first line of the menu
language = "en"               # of the ready-made pages: en or de
timezone = "Europe/Vienna"    # of the times on them; without it UTC
map = true                    # map below a place, from OpenStreetMap
map_look = "grey"             # black-white, grey, colours-4 or colours-8

[[wap.items]]
id = "positions"              # address: /brew/wap/positions
title = "Positions"
kind = "positions"            # stations, radios, positions, networks, pictures, page (html) or link (url)
for_all = false
issis = [1234567]
```

The menu is the whole list: with `[[wap.items]]` in the file only those entries
are shown. Without a `[wap]` section the pages are on, with *Stations* and
*Radios* for all and *Positions* closed.
