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
| Positions | last GPS position with date and time, and distance and direction from the asking radio; the nearest first |
| Multi Network | the links to other networks, to switch them on and off (see below) |
| Picture test | small pictures in several formats and widths, to see what a radio can draw; needs Bost FlowStation v0.8.23 or newer |
| Own page | HTML that you type or upload, at most 32 KB; text and links arrive on the radio |
| Picture | a photo, a logo or a drawing that you upload, made small enough for a radio (see *Own pictures*); needs Bost FlowStation v0.8.23 or newer |
| Link | another web site; the station loads it without the Brew login |

Behind an entry the menu shows how many there are (stations, radios,
positions) and an arrow where the entry opens a menu of its own, and it marks a
link to another web site with *(Web)*. A list
starts with its name and the number of its entries, a single page says where it
is in the list (*2 of 3*).

`<` and `>` next to a name lead to the entry before and after it in the list.
*Map* below a position and below the location of a station shows the area around
it. Above the map are its three zooms: *Wide* (about 5 km), *Mid* (streets,
about 650 m) and *Near* (single houses, about 170 m). The server loads the map
from OpenStreetMap, draws it in few colours and cuts it into PNG pictures of at
most 541 octets, because a radio gets no more in one answer. OpenStreetMap sees
which area is asked for, not for whom. The server keeps the map for a week in
memory. The switch is *Map* in the settings of the page. The station needs Bost
FlowStation v0.8.23 or newer.

The map is 208 pixels wide and up to 128 high. It arrives in at most 8 pictures;
where there is a lot to draw, as in a city, it gets lower instead. What does not
fit on the page of the map (*Back*) is on a second one (`>>`).

*Look of the map* in the same settings, for all radios. More pictures take
longer on air:

| Look | `map_look` | Pictures |
| --- | --- | --- |
| Black and white | `black-white` | 1 to 7 |
| Shades of grey (default) | `grey` | about 3 to 8 |
| 4 colours: black, grey, green, white | `colours-4` | about 3 to 8 |
| 8 colours, with water and a red mark | `colours-8` | about 3 to 8 |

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

## Own pictures

An entry of the kind *Picture* shows a picture of your own: choose a photo, a
logo or a drawing in the entry (any picture your browser can open). The server
makes it at most 208 pixels wide, brings it down to a few colours and cuts it
into PNG pictures of at most 541 octets below each other, like the map. *On the
radio* in the entry shows the result, with the number of its parts, before you
save. A radio loads each part in about 2 seconds.

| Look of the picture | Made of | Suits |
| --- | --- | --- |
| Colours (default) | up to 16 colours of the picture | signs, logos, drawings |
| Shades of grey | 4 shades | photos |
| Black and white | dots, as in a newspaper | photos with fine detail |

*Size of the picture* is large (up to 8 parts, default) or small (up to 4). A
picture that needs more parts gets narrower in steps, down to 48 pixels; a
photo with a lot of detail stays wider in shades of grey. A picture that does
not fit even then is refused. To change look or size later, choose the file
again.

The server keeps only the finished small picture, in the config file with its
entry (`picture`). The station needs Bost FlowStation v0.8.23 or newer and the
radio must draw PNG pictures; the picture test shows that.

## Look of the pages

*Look of the pages* in the settings, for all radios:

| Look | `look` | What the radio gets |
| --- | --- | --- |
| Text (default) | `text` | text, links and small pictures; every station passes that on |
| Colours and number keys | `colours` | a light blue title band with a symbol, a line below each entry, every second one shaded; the keys 1 to 9 open the entries and 0 leads back, each key on yellow; values stand below their name on a shaded band; what is switched on stands on green |
| Symbols | `icons` | the title band and a small symbol in front of each entry, the lines as in *Text* |

*Colours* and *Symbols* are pages built for the browser of a radio: XHTML with a
style sheet. A station passes such a page on as it is when it runs Bost
FlowStation v0.8.23 or newer and the radio takes answers that are large enough.
Every other station gets *Text*, so nothing changes there.

- They take longer on air. Such a page has up to about 1400 octets instead of
  545, and each symbol is a request of its own the first time a radio shows it.
- What a radio draws of a style sheet is up to its browser. *Style test* at the
  end of the picture test shows it in 14 numbered lines, whatever the look is. A
  photo of the display tells which look fits the radio.
- Both looks keep to what a Motorola MTP6650 draws (UP.Browser 6.3, style test
  of 24 December 2026): the background of a line and of a number key, borders,
  symbols and the number keys themselves. That browser leaves the colour, the
  weight and the size of the text as they are, floats nothing and draws no
  background behind a link. So all text is dark on a light background.
- A page that is longer than one answer comes in parts, with `<` and `>` between
  them. In *Colours* a part has at most nine entries, one for each number key.
- Own pages and links to web sites stay as they are in every look.
- The preview on the dashboard shows the chosen look.

How a station asks for such a page: it names the octets it has for the style
sheet and the content of one answer in the request header `X-Brew-Wap-Room`,
with each address of a link or a picture counted as 11 octets. The server marks
the page with `X-Brew-Wap-Page: ready`.

## Language

The pages are in English or German: *Language on the radio* in the settings. At the
end of the menu each radio can choose the other one (*Deutsch* or *English*). The
server keeps the choice per ISSI in the file `<storage>.wap-languages`. Standard
names in the menu, such as *Positions*, are translated; a name of your own, own
pages and links stay as they are.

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
language = "en"               # of the pages: en or de; a radio can choose the other one
timezone = "Europe/Vienna"    # of the times on them; without it UTC
map = true                    # map below a place, from OpenStreetMap
map_look = "grey"             # black-white, grey, colours-4 or colours-8
look = "text"                 # of the pages: text, colours or icons

[[wap.items]]
id = "positions"              # address: /brew/wap/positions
title = "Positions"
kind = "positions"            # stations, radios, positions, networks, pictures, page (html), picture or link (url)
for_all = false
issis = [1234567]
```

The menu is the whole list: with `[[wap.items]]` in the file only those entries
are shown. Without a `[wap]` section the pages are on, with *Stations* and
*Radios* for all and *Positions* closed.
