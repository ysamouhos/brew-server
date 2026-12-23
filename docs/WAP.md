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

Dashboard: **WAP**, under Integrations (admins only). Changes apply at once and
are written to the config file.

| Entry | Shows |
| --- | --- |
| Stations | every station with the number of its radios, or offline; with its location also distance and direction |
| Radios | registered radios with call sign, station and groups |
| Positions | last GPS position with its age, and distance and direction from the asking radio |
| Own page | HTML that you type or upload, at most 32 KB; text and links arrive on the radio |
| Link | another web site; the station loads it without the Brew login |

**On the radio** next to the menu shows the pages as a radio sees them. Enter
its ISSI under *Seen by* to check its rights.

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
title = "Brew"
language = "en"               # of the ready-made pages: en or de

[[wap.items]]
id = "positions"              # address: /brew/wap/positions
title = "Positions"
kind = "positions"            # stations, radios, positions, page (html) or link (url)
for_all = false
issis = [1234567]
```

The menu is the whole list: with `[[wap.items]]` in the file only those entries
are shown. Without a `[wap]` section the pages are on, with *Stations* and
*Radios* for all and *Positions* closed.
