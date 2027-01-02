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
| Own page | HTML, XHTML or WML that you type or upload, at most 32 KB; text, links, forms and up to 6 inserted pictures arrive on the radio (see *Own pages*) |
| Picture | a photo, a logo or a drawing that you upload, made small enough for a radio (see *Own pictures*); needs Bost FlowStation v0.8.23 or newer |
| Link | another web site; the station loads it without the Brew login |
| Weather | the weather where the radio is: now, the high and the low of today, and four days ahead (see *Weather*) |

Behind an entry the menu shows how many there are (stations, radios,
positions) and an arrow where the entry opens a menu of its own, and it marks a
link to another web site with *(Web)*. A list
starts with its name and the number of its entries, a single page says where it
is in the list (*2 of 3*).

`<` and `>` next to a name lead to the entry before and after it in the list.
*Map* below a position and below the location of a station shows the area around
it. Above the map are its three zooms: *Wide* (about 5 km), *Mid* (streets,
about 650 m) and *Near* (single houses, about 170 m); in the look with colours
the keys 1, 2 and 3 of the radio choose them. The server loads the map
from OpenStreetMap, draws it in few colours and cuts it into PNG pictures of at
most 541 octets, because a radio gets no more in one small answer (see *Larger
pictures* for radios that take more). OpenStreetMap sees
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

## Weather

A menu entry of the kind *Weather* shows the weather where the radio is that
asks: the temperature and the sky now, the high and the low of today and how
likely rain is, then the next four days, each with a small symbol, its high
and low and the chance of rain in percent. The radio's last GPS position
counts; a radio without one gets the weather at the location of its station,
which the page then names. Without either the page asks to switch on GPS.

The forecast comes from [Open-Meteo](https://open-meteo.com) (no key, free for
non-commercial use, data under CC BY 4.0), the name of the place from
OpenStreetMap (Nominatim). The page names both.

- **Both services see the place that is asked for.** The server rounds it
  first: *Place for the weather, rounded to* in the settings of the page, 100 m,
  500 m (default) or 1 km (`weather_accuracy`). Nothing else about the radio
  leaves the server. Until you make the entry, no place is sent anywhere.
- *Name of the place* in the settings (`weather_place`) is on unless you switch
  it off. Off: nothing is asked of OpenStreetMap, and the locator of the place
  stands above the weather.
- Nominatim has a [usage policy](https://operations.osmfoundation.org/policies/nominatim/):
  at most one request a second, results are kept and not asked for again, no
  systematic queries. The server keeps to it: it asks once per place and
  language, one request after the other, and names itself in the request. A
  server with many radios that move a lot should switch *Name of the place*
  off or use its own Nominatim.
- A forecast is kept for 15 minutes, so radios at the same place share one
  request. Open-Meteo allows up to 10 000 requests a day.
- In the look with colours the page has about 1300 octets and up to five small
  symbols, each a request of its own the first time a radio shows it.
- Like every entry it is open for all radios or only for listed ISSIs.

## Larger pictures

A station names with every request how large a picture may be for its radio
(`X-Brew-Wap-Picture`, in octets). The server then cuts maps and own pictures
into as few parts as fit:

| The radio takes | Parts of at most | A map arrives in |
| --- | --- | --- |
| small answers, or the station names nothing | 541 octets | up to 8 parts |
| answers of 1400 octets | 1300 octets | fewer parts, mostly 2 or 3 |
| an answer in several packets | 8000 octets | one picture, no lines between parts |

The picture is the same in every case and takes about as long to load; a
radio draws a part when all of it has arrived. If the browser of a radio does
not take an answer in several packets after all, the station notices: that
picture fails once, and from the next page on the radio gets parts again.

*Larger pictures* in the settings of the page (`large_pictures`) is on unless
you switch it off; off means parts of 541 octets for every radio. Switch it off
if a radio shows no pictures. Needs Bost FlowStation v0.8.23 or newer.

## Own pages

An own page is text, HTML, XHTML or WML, typed in or uploaded as a file.

- The station passes on its text, its links and its forms: text and password
  fields, selection lists, check boxes and the button. What a radio fills in goes
  through the station to the address the form names, so a search field for a web
  site works. Style sheets and scripts of an own page are left out, and
  so are pictures that its HTML loads from elsewhere.
- *Insert picture* puts a picture where the cursor is, made small enough for a
  radio like an own picture (see *Own pictures*), up to 6 on a page. In the page
  it stands as `<img src="picture1">`, which you can move like text; its look is
  chosen below the page. The config file keeps the pictures of a page in
  `pictures`. *Insert link* asks for text and address and writes the link.
- Text without HTML of its own (nothing but links, pictures and bold or italic
  letters) keeps its lines as you typed them.
- A radio that takes only WML gets the page without its pictures, and a page
  written in WML has none.
- A deck of WML (a page with `<wml>`) is given to the station as it is, with the
  way back to the menu in its last card. The station shows it to a radio that
  takes XHTML too.
- The server adds the way back to the menu to every own page.
- The preview shows the fields and the button of a form; they do nothing there.
- Forms need Bost FlowStation v0.8.23 or newer. An older station shows the text
  and the links of the page.

## Page format for the radios

*Page format for the radios* in the settings says what the stations send:

| Choice | `markup` | What happens |
| --- | --- | --- |
| Automatic (default) | `auto` | the station gives each radio what its browser takes: XHTML to a browser of WAP 2, WML to one of WAP 1 |
| XHTML (WAP 2) | `xhtml` | every radio gets XHTML, whatever its browser says |
| WML (WAP 1) | `wml` | every radio gets WML: text, links and forms, without colours and pictures |

*Automatic* fits nearly always. *WML* is the way to try the pages of an old
radio on a newer one, and *XHTML* helps with a browser that names the wrong
thing. While WML or XHTML is chosen, the server names it in the response header
`X-Brew-Wap-Markup` of every page, and the station follows it from that page on.
Needs Bost FlowStation v0.8.23 or newer; an older station sends XHTML.

## Look of the pages

*Look of the pages* in the settings, for all radios:

| Look | `look` | What the radio gets |
| --- | --- | --- |
| Colours and number keys (default) | `colours` | a light blue title band with a symbol, a line below each entry, every second one shaded; the keys 1 to 9 open the entries and 0 leads back, each key on yellow; what is behind an entry (a count, a distance, on or off) stands at the right edge; values stand below their name on a shaded band; what is switched on stands on green |
| Text only | `text` | text, links and small pictures; every station passes that on |

*Colours* is a page built for the browser of a radio: XHTML with a style sheet.
A station passes such a page on as it is when it runs Bost FlowStation v0.8.23
or newer and the radio takes answers that are large enough. Every other station
gets *Text*, so nothing changes there.

- It takes longer on air. Such a page has up to about 1400 octets instead of
  545, and the symbol of a title is a request of its own the first time a radio
  shows it.
- What a radio draws of a style sheet is up to its browser. *Style test* at the
  end of the picture test shows it in 14 numbered lines, whatever the look is. A
  photo of the display tells whether the look fits the radio. If it does not,
  choose *Text only*.
- The look keeps to what a Motorola MTP6650 draws (UP.Browser 6.3, style test
  of 24 December 2026): the background of a line and of a number key, borders,
  symbols and the number keys themselves. That browser leaves the colour, the
  weight and the size of the text as they are, floats nothing and draws no
  background behind a link. So all text is dark on a light background.
- A page that is longer than one answer comes in parts, with `<` and `>` between
  them. A part has at most nine entries, one for each number key.
  On the further parts of the menu key 0 leads back to its first part.
- How much fits into a part is up to the station. One that sends an answer in
  several packets to a browser that takes it names the room of two packets, and
  a part of the menu has nine entries. With one packet it has about seven.
- What is behind an entry stands at the right edge: in the line of the entry
  where both fit it, else in a line of its own below it. That takes about 60
  octets an entry. Where it would cost the page a further part, as in a menu
  with nine entries, the page is written with it right behind the name instead.
- Own pages and links to web sites stay as they are in both looks.
- The preview on the dashboard shows the chosen look.

How a station asks for such a page: it names the octets it has for the style
sheet and the content of one answer in the request header `X-Brew-Wap-Room`,
with each address of a link or a picture counted as 11 octets. The server marks
the page with `X-Brew-Wap-Page: ready`.

## Language

The pages are in English or German: *Language on the radio* in the settings. At the
end of the menu each radio can choose the other one (*Deutsch* or *English*);
with *Radios may choose the language* switched off that link is gone and every
radio gets the language of the settings. The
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

- The list also takes **ISSI groups** (Directory, tab *ISSI groups*, see
  [Routing.md](Routing.md)): type the name of the group. The entry stays linked
  to it. A radio you add to the group later gets the entry at once, a radio you
  remove loses it. Single ISSIs can stand next to groups. Renaming a group
  renames it here too, and a group that an entry names cannot be deleted.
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
language = "en"               # of the pages: en or de
language_choice = true        # a radio can choose the other one at the end of the menu
timezone = "Europe/Vienna"    # of the times on them; without it UTC
map = true                    # map below a place, from OpenStreetMap
map_look = "grey"             # black-white, grey, colours-4 or colours-8
look = "colours"              # of the pages: colours or text
markup = "auto"               # what the radios get: auto, xhtml or wml
large_pictures = true         # maps and own pictures in as few parts as a radio takes
weather_accuracy = 500        # metres the place is rounded to for the weather: 100, 500 or 1000
weather_place = true          # name of the place above the weather, from OpenStreetMap

[[wap.items]]
id = "positions"              # address: /brew/wap/positions
title = "Positions"
kind = "positions"            # stations, radios, positions, networks, pictures, page (html), picture or link (url)
for_all = false
issis = [1234567]
issi_groups = ["TMOAut_Team"] # optional: ISSI groups from [issi_groups], their radios count as listed
```

The menu is the whole list: with `[[wap.items]]` in the file only those entries
are shown. Without a `[wap]` section the pages are on, with *Stations* and
*Radios* for all and *Positions* closed.
