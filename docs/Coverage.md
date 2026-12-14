# Coverage map

The map (**Monitor → Map**) has a **Coverage** layer: where radios were
heard, and how strongly. Tick *Coverage* in the box at the top right of the
map.

## What is recorded

A sample is a radio's position together with the uplink level its station
measured for it at about the same time:

- the position: a LIP report or a text beacon the server decoded (the same
  positions the map draws);
- the level: what the station the radio is registered on reported for it
  (`SERVICE_RSSI` on the Brew connection, FlowStation
  `[brew] feature_rssi_export = true`, or the station's telemetry). A level
  counts when it was measured up to 5 s before the position or up to 10 s
  after it, so a radio that talks right after it sent where it is adds
  samples too. Every level is used once.

Samples are summed up per tile of about 13 m (web mercator, zoom 21) and
per station; per cell (`<login>/<cell>`) when the station reported the
radio's cell. Per tile the server keeps the number of samples, the mean, the
weakest and the strongest level and when the last one came. No radio is
stored with a sample.

Not recorded: radios on a terminal or bridge login, radios registered on
another server, and stations marked **mobile**.

## What the levels mean

The level is **dBFS at the station's receiver**: relative to full scale of
its SDR, not dBm. It is not calibrated and depends on the station's SDR,
gain and antenna. So the map compares places of one station; a tile of one
station is not comparable with a tile of another. The colour scale runs from
the weakest to the strongest tile in view (dark = weak, yellow = strong) and
shows both values. It lies on the map itself, not in the box: on a phone as
a strip at the bottom, which stays when the menu is folded, on a wide screen
at the top next to the box.

**In dBm where the station has a measuring table.** A station with a table
for the cell (FlowStation, RF page, *RX alignment (dBm)*; Brew extension
`rssi-dbm`) reports each level in dBm too. Such a tile keeps both. The map
is in dBm, with the S value, when every tile in view has it; the choice
**Level** shows only the tiles in dBm, or everything in dBFS. Tiles in dBm
of different stations can be compared. A tile is in dBm while its newest
sample came in dBm: after a change of the receiver the station's table no
longer applies, its new samples come in dBFS only and the tile is dBFS again
(use **Soft reset** after such a change, as after work on the antenna).

It is the uplink (radio to station). A hand-held radio with a small antenna
gives lower levels than a vehicle radio at the same place.

## The layer

On a phone (up to 640 px wide) the Coverage box at the top right of the map
is folded away behind a menu button, so it does not cover the map; a tap
opens and closes it.

- **All stations (strongest)**: per tile the station with the strongest mean.
- One station. When a station has more than one cell, a second list under
  it picks one of its cells (or all of them); a station with one cell has
  no such list.
- How the samples are drawn: **Filled in between the samples** (default)
  estimates the level between tiles with samples from the samples around a
  place: their mean, the nearer the heavier (inverse distance, more samples
  = more weight), up to 12 tiles as drawn away and fainter the further the
  nearest sample is. Only between samples: a place is filled when there are
  samples around it on more than one side (no gap of half a turn or more),
  so nothing is drawn beyond the outermost sample of a station; how far a
  cell reaches past it would need terrain, antenna heights and power. A click says whether a place was measured or estimated.
  It is a calculation between measurements, not a propagation model: hills
  and buildings are not known to it. **Samples only, blended** and
  **Samples only, squares** draw only what was measured.
- A square has its true size (a tile is about 13 m): 32 px wide at zoom 18
  and half of that per step out, down to a smallest size. Further out the
  squares keep that size on the screen and tiles are merged into larger ones
  (twice the size per zoom step), so a single sample never looks like a wide
  area. The list **Detail** picks the smallest size: **standard** 8 px,
  **precise** 4 px (the shape of what was measured is the most exact, single
  samples far out are hard to see) or **coarse** 16 px. It is kept in the
  browser. A click on a tile shows the
  mean, the strongest level, the number of samples, the station and the time
  of the last sample.
- Who sees the map sees the layer; visitors who are not signed in only when
  they may see tracks (`[map] guests_see_track`).

## Mobile stations and clearing (admins)

Every station is recorded; there is no switch for the recording as a whole.

- **Mobile station** at the login (Accounts, edit a login, under *Type*):
  nothing is recorded for a station that moves.
- In the box on the map under *Recorded data*: **Clear** per station (with
  its cells) and **Clear all**.
- **Soft reset** per station, for after work on the antenna: the map keeps
  its squares, but each with one sample of its mean so far, so what is
  measured from now on outweighs the old after a few samples. (The single
  samples are not stored, so the mean stands in for "the last value".)

```toml
[coverage]
mobile = ["1000009"]    # station logins that are not recorded
```

Applied at once and written to the config file. The data is in
`<storage path>.coverage` (written every five minutes; at most 500 000 tiles; the ones not heard for the
longest go first), in memory only with `[storage]` off.

## API

- `GET /api/coverage?z=<8..21>&source=<login or login/cell>&b=<west,south,east,north>`:
  `tiles` as `[x, y, mean dBFS, samples, strongest dBFS, last ms, source index, mean dBm, strongest dBm]`
  (the last two `null` for a tile that is not in dBm)
  at zoom `z`, and `sources`.
- `POST /api/accounts` (admins) takes `"mobile": true/false` with the login.
- `POST /api/coverage/clear` (admins): `{"source":"login"}`, or `{}` for all;
  with `"soft":true` a soft reset instead.

In the coverage box a station is listed by the name entered for it (Accounts,
*Info*), by its login only where there is none.
