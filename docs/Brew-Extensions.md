# Brew extensions for cell changes between Basestations

This document specifies the additions to the Brew protocol that let a radio
keep its calls when it moves from one Basestation to another. It is written
for people who build a Brew server or a Basestation other than brew-server
and FlowStation, and is meant to be enough on its own to implement them.
Operator documentation is in [Handover.md](Handover.md).

All additions are optional and negotiated. A server or Basestation that does
not know them never sends or receives any of them, so TetraPack, Brandmeister
and older Basestations keep working unchanged.

References to ETSI are to TS 100 392-2 V3.10.1 (2023-03), the TETRA V+D air
interface. Nothing here changes the air interface: the extensions only carry
what the ETSI procedures on the Basestation need from the other Basestation.

## 1. Terms

| Term | Meaning |
| --- | --- |
| Basestation | A Brew client in Basestation mode (`X-Brew-Mode: Basestation` or no mode header). One Basestation (one WebSocket connection) may serve several cells. |
| Cell | One TETRA cell, identified on the air by network (MCC, MNC), main carrier and band plan, and location area (LA). |
| A, serving / old Basestation | The Basestation the radio is on, or was on. |
| B, target / new Basestation | The Basestation the radio moves to. |
| Announced reselection | The radio tells A first with U-PREPARE (clause 18.3.4.7). Types 1, 2, 3, see clause 18.3.4.7.0. |
| Unannounced reselection | The radio leaves A during a call without telling it and restores the call on B (clause 18.3.4.7.3). |
| Undeclared reselection | As unannounced, without a call (clause 18.3.4.7.2). |
| Late entry | A connection that becomes a participant of a running group call gets the call's `GROUP_TX` and the rest of the over (section 9). |

"Handover" in the extension names is kept for compatibility: TETRA has no
network-controlled handover, the radio decides when it changes cells.

## 2. Base protocol assumed

Everything else is plain Brew as specified in the TETRA Homebrew Protocol:
binary WebSocket messages, first byte the class, second byte the type.
The extensions use:

| Class | Value | Used for |
| --- | --- | --- |
| `CLASS_SUBSCRIBER` | `0xf0` | `SUB_REGISTER` (1), `SUB_REREGISTER` (2), `SUB_DEREGISTER` (0), `SUB_AFFILIATE` (8): unchanged. A registration on B is what moves a radio. |
| `CLASS_CALL_CONTROL` | `0xf1` | `GROUP_TX` (2), `GROUP_IDLE` (3), `CALL_RELEASE` (10) with its cause byte, `SIMPLEX_GRANTED` (12), `SIMPLEX_IDLE` (13): unchanged. |
| `CLASS_SERVICE` | `0xf4` | All new messages, types `0x14` to `0x24`. `0x10` to `0x13` are taken (RSSI, emergency, blacklist command, blacklist). |

Routing stays as in Brew: one routing entry per ISSI, the newest registration
wins, and a registration keeps the ISSI's group affiliations.

## 3. Negotiation

Two gates, one per direction.

### 3.1 Server offer: `X-Brew-Extensions`

The server adds a response header to the HTTP 101 of a Basestation's
WebSocket upgrade:

```
X-Brew-Extensions: bts-info, handover-v1, ms-cell, ms-moved, ms-reselection, call-restore, call-handoff, cell-directory, group-access, issi-check, group-sds, mni
```

- Comma separated, names trimmed of spaces, empty names ignored, order
  irrelevant, unknown names ignored by the Basestation.
- Sent only to Basestation-mode connections, on the 101 itself (a
  Basestation without credentials skips the discovery GET, so the GET is not
  enough).
- A Basestation sends an extension message only when the header names its
  extension. No header (TetraPack, Brandmeister, older servers): it sends none.
- A server may offer a subset; each extension below names what it needs.
- brew-server offers `mni` only while Multi Network is switched on and has
  networks configured.
- brew-server offers `fleet-control` while its control channel (`[control]`)
  is on. It is not a Brew message: Fleet Control runs over the control
  channel, which carries the same offer in its own 101 (section 12c and
  `docs/Fleet-Control.md`).

### 3.2 Basestation capability: `capabilities` in `SERVICE_BTS_INFO`

Some messages go from the server to a Basestation. The server sends them only
to a Basestation that named the capability in its last `SERVICE_BTS_INFO`
(section 5.1), so a Basestation that cannot handle them never gets them.

| Capability | The Basestation | Announce only when the server offered |
| --- | --- | --- |
| `handover-v1` | answers relayed handover requests as target, and grants the floor to a talker that moved to it (section 7.3) | `handover-v1` |
| `ms-moved` | wants `SERVICE_MS_MOVED` | `ms-moved` (FlowStation: together with `handover-v1`) |
| `call-restore` | takes individual calls that move with their radio | `call-restore` (FlowStation: together with `handover-v1`) |
| `call-handoff` | hands a local call between two of its radios to the network, and joins a network call of two of its radios locally (section 8.5) | `call-handoff` (FlowStation: together with `call-restore`, not on multi-cell stations yet) |
| `cell-directory` | wants `SERVICE_CELL_DIRECTORY` (section 5.3) | `cell-directory` (FlowStation: on its own, also on multi-cell stations) |
| `group-access` | refuses group attachments and requests to talk itself, from `SERVICE_GROUP_ACCESS` (section 12) | `group-access` (FlowStation: on its own, also on multi-cell stations) |
| `mni` | takes radios of other networks and tells the server their network (section 12b) | `mni` |

### 3.3 Summary

| Type | Name | Direction | Extension offered | Capability needed |
| --- | --- | --- | --- | --- |
| `0x14` | `SERVICE_BTS_INFO` | Basestation → server | `bts-info` | – |
| `0x15` | `SERVICE_HO_PREPARE` | A → server → B | `handover-v1` | A and B: `handover-v1` |
| `0x16` | `SERVICE_HO_FORWARD_REG` | A → server → B | `handover-v1` | A and B: `handover-v1` |
| `0x17` | `SERVICE_HO_RESULT` | B → server → A, or server → A | `handover-v1` | A: `handover-v1` |
| `0x18` | `SERVICE_MS_CELL` | Basestation → server | `ms-cell` | – |
| `0x19` | `SERVICE_MS_MOVED` | server → A | `ms-moved` | A: `ms-moved` |
| `0x1A` | `SERVICE_MS_RESELECTION` | A → server | `ms-reselection` | – |
| `0x1B` | `SERVICE_CALL_RESTORE` | B → server → B | `call-restore` | B: `call-restore` |
| `0x1C` | `SERVICE_CALL_NOT_RESTORED` | B → server | `call-restore` | B: `call-restore` |
| `0x1D` | `SERVICE_CELL_DIRECTORY` | server → Basestation | `cell-directory` | `cell-directory` |
| `0x1E` | `SERVICE_CALL_HANDOFF` | server → A → server | `call-handoff` | A: `call-handoff` |
| `0x1F` | `SERVICE_GROUP_ACCESS` | server → Basestation; Terminal or Basestation app → server → it (12.3) | `group-access` | `group-access` |
| `0x20` | `SERVICE_NETWORKS` | server → Basestation | `mni` | `mni` |
| `0x21` | `SERVICE_MS_NETWORK` | Basestation → server | `mni` | `mni` |
| `0x22` | `SERVICE_GROUP_NETWORK` | Basestation → server | `mni` | `mni` |
| `0x23` | `SERVICE_CALL_NETWORK` | both | `mni` | `mni` |
| `0x24` | `SERVICE_ISSI_CHECK` | Basestation → server → Basestation | `issi-check` | – |
| `0x2A` | `SERVICE_EMERGENCY_CLEAR` | server → Terminal app → server (12.4) | `emergency-clear` (Terminal logins only) | – |
| `0x2B` | `SERVICE_SDS_TIME` | Basestation → server (12j) | `sds-time` | – |
| `0x2C` | `SERVICE_EMERGENCY_END` | Basestation → server (12k) | `emergency-end` | – |
| `0x2D` | `SERVICE_STATUS_MSG` | both directions; also Terminal app ↔ server (12l) | `status-msg` | `status-msg` |
| `0x2E` | `SERVICE_STATUS_LIST` | server → Terminal app (12l) | `status-msg` | – |
| `0x30` | `SERVICE_SERVER_NOTICE` | server → Basestation (12m) | `server-notice` | `server-notice` |
| `0x31` | `SERVICE_GROUP_RELEASE` | Basestation → server → Basestation (12o) | `group-release` | receiver: `group-release` |

`rssi-dbm` (12i) has no message type of its own: it adds fields to
`SERVICE_RSSI` (`0x10`).

A minimal server can implement `bts-info` and `handover-v1` alone (announced
reselection), and add the others one by one; each is independent except where
noted.

## 4. Framing and common fields

Every new message is

```
0xf4  <type>  <UTF-8 JSON object>  0x00
```

the same as the existing `CLASS_SERVICE` messages. Example, `SERVICE_MS_MOVED`
for ISSI 2320001:

```
f4 19 7b 22 69 73 73 69 22 3a 32 33 32 30 30 30 31 7d 00
      {  "  i  s  s  i  "  :  2  3  2  0  0  0  1  }
```

Rules for all messages:

- Unknown JSON fields are ignored, so later versions can add fields.
- A malformed message (bad JSON, missing required field, value out of range)
  is logged and dropped without an answer. Every exchange has a timeout on
  the side that waits, so a drop is safe.
- Only Basestation-mode connections are heard; the same message from a
  Terminal or Peer connection is ignored (exception: `mni` from a terminal
  that took up the offer, section 12b.6).
- Numbers are JSON integers.

| Field | Range | Meaning |
| --- | --- | --- |
| `issi` | 0 to 16777215 (24 bits) | the radio |
| `mcc` | 0 to 1023 | mobile country code |
| `mnc` | 0 to 16383 | mobile network code |
| `carrier` | 0 to 4095 | main carrier number |
| `carrier_ext` | 0 to 1023 | **absolute** band plan of the carrier, see below |
| `location_area` | 0 to 16383 | location area |
| `sdu` + `sdu_len_bits` | hex string + 1 to 4096 | an MM PDU, see below |

**`carrier_ext`** has the layout of the ETSI "main carrier number extension"
(the frequency band, offset, duplex spacing and reverse operation elements):

| Bits | Element |
| --- | --- |
| 9 to 6 | frequency band (4 bits) |
| 5 to 4 | offset: 0 = 0, 1 = +6.25 kHz, 2 = −6.25 kHz, 3 = +12.5 kHz |
| 3 to 1 | duplex spacing (3 bits) |
| 0 | reverse operation |

It is always filled in, never "same as the serving cell": a Basestation whose
neighbour entry has no extension fills in its own band plan. Downlink
frequency = band × 100 MHz + carrier × 25 kHz + offset (clause 21.4.4.1).
Example: band 4, offset 0, duplex spacing 4, normal operation =
`(4 << 6) | (0 << 4) | (4 << 1) | 0` = 264; carrier 1528 is then
438.200 MHz.

**Cell key.** A cell is found network wide by `(mcc, mnc, carrier,
carrier_ext)`, optionally narrowed by `location_area`. When no cell has that
exact key, the server takes a cell on the same downlink: same network,
carrier, frequency band and offset (bits 9 to 4 of `carrier_ext`). The duplex
spacing and reverse operation bits (3 to 0) only set the uplink, and a
neighbour entry without an extension takes the serving cell's band plan
(TS 100 392-2 table 18.64 note 1), so they may differ between how a cell is
listed as a neighbour and how its own Basestation announces it.

**`sdu`** is the MM PDU exactly as the air interface carries it: lower-case
hex (upper case accepted on input), exactly `ceil(sdu_len_bits / 8)` bytes,
the PDU's first bit in the most significant bit of the first byte, padding
bits at the end of the last byte. `sdu` and `sdu_len_bits` always go
together.

## 5. Cell registry and radio location

### 5.1 `SERVICE_BTS_INFO` (0x14)

Basestation → server, extension `bts-info`. Sent once after every (re)connect
and again whenever the cell configuration changes. Each message replaces the
connection's previous one completely.

```json
{"mcc":232,"mnc":5,
 "cells":[{"cell":0,"carrier":1528,"carrier_ext":264,"location_area":2}],
 "capabilities":["handover-v1","ms-moved","call-restore"]}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `mcc`, `mnc` | yes | the network of all cells of the connection |
| `cells` | yes | 1 to 16 entries, one per cell the connection serves; no carrier twice |
| `cells[].cell` | no | the cell's number within the Basestation (label only, unique in the message); default its position in the list |
| `cells[].carrier`, `cells[].carrier_ext`, `cells[].location_area` | yes | as in section 4 |
| `capabilities` | no | up to 16 strings of 1 to 32 characters (section 3.2); default none |
| `cells[].ms_txpwr_max_dbm` etc. | no | what the cell broadcasts, see 5.1.1 |

#### 5.1.1 Optional cell fields: what the cell broadcasts

A Basestation may add what each cell broadcasts, so other Basestations can
list the cell as a neighbour with the right values (section 5.3). FlowStation
sends them when the server offered `cell-directory`; a server that does not
know them ignores them (unknown fields, section 4).

```json
{"cell":0,"carrier":1528,"carrier_ext":264,"location_area":2,
 "ms_txpwr_max_dbm":30,"rxlev_access_min_dbm":-100,
 "service_details":{"registration":true,"deregistration":true,"priority_cell":false,
   "no_minimum_mode":false,"migration":false,"system_wide_services":true,"voice_service":true,
   "circuit_mode_data_service":false,"sndcp_service":false,"aie_service":false,"advanced_link":false},
 "neighbours":[{"mcc":232,"mnc":5,"carrier":1530,"carrier_ext":264,"location_area":1}]}
```

| Field | Range | Meaning (TS 100 392-2) |
| --- | --- | --- |
| `ms_txpwr_max_dbm` | 15 to 45 in 5 dB steps | MS_TXPWR_MAX_CELL of the cell's SYSINFO: the highest power an MS may use on the cell. Element values 1 to 7 of table 18.57 (value = 10 + 5 × element); element 0 is reserved and never sent. A neighbour entry carries it as "maximum MS transmit power", used by the MS in C2 (clause 23.7.1.2) |
| `rxlev_access_min_dbm` | −125 to −50 in 5 dB steps | RXLEV_ACCESS_MIN of the SYSINFO (table 21.65: element 0 = −125 dBm, each step +5 dB): the lowest level at which an MS may access the cell, reference of C1 / C2. A neighbour entry carries it as "minimum RX access level" |
| `service_details` | object of `true` / `false` | the "BS service details" the cell broadcasts (clause 18.5.2.1, table 18.26), one key per bit, see below |
| `neighbours` | 0 to 7 entries | the neighbour cells the cell broadcasts in D-NWRK-BROADCAST (at most 7, table 18.71), see below |

`service_details` keys, in the bit order of table 18.26 (the reserved bit
between circuit mode data and SNDCP is not sent):

| Key | Bit is 1 when |
| --- | --- |
| `registration` | registration is mandatory on the cell |
| `deregistration` | de-registration is requested on the cell |
| `priority_cell` | the cell is a priority cell |
| `no_minimum_mode` | the cell never uses minimum mode ("minimum mode service" element) |
| `migration` | migration is supported by the cell |
| `system_wide_services` | normal mode, system wide services supported (0 = temporarily not supported) |
| `voice_service` | TETRA voice service is supported |
| `circuit_mode_data_service` | circuit mode data service is supported |
| `sndcp_service` | SNDCP service is available |
| `aie_service` | air interface encryption is available |
| `advanced_link` | advanced link is supported |

Send the bits as the cell broadcasts them at that moment (FlowStation sends
`system_wide_services` true while a network link is configured, as its SYSINFO
does). A key may be left out (unknown); unknown keys are ignored.

`neighbours[]` entries, one per "neighbour cell information for CA" element
(table 18.64) the cell broadcasts, including the Basestation's own other
cells:

| Field | Required | Meaning |
| --- | --- | --- |
| `carrier` | yes | main carrier number |
| `carrier_ext` | yes | absolute band plan (section 4). Where the broadcast element leaves the extension out, the neighbour is on the serving cell's band plan (table 18.64 note 1): fill that in |
| `mcc`, `mnc` | no | default: the announcement's `mcc` / `mnc` (table 18.64 note 2: absent = same as the serving cell) |
| `location_area` | no | default: the LA of the cell that lists it (note 2). FlowStation always fills it in |

Server: a value out of range or of the wrong type in an optional field is
logged and that field alone is dropped; the cell and the rest of the
announcement still count, so a newer or wrong optional field never costs a
Basestation its handovers. More than 7 neighbours drops `neighbours`.

Server:

- Keeps a registry `(mcc, mnc, carrier, carrier_ext) → connection` (with each
  cell's LA). Removed when the connection closes.
- Two connections with the same key: the one that announced last serves it (a
  reconnecting Basestation beats its own dead connection); the clash is
  logged and may be shown. When the serving connection goes, the key falls
  back to the other claimant.
- A malformed message is logged; the previous announcement stays.

### 5.2 `SERVICE_MS_CELL` (0x18)

Basestation → server, extension `ms-cell`. Sent right after every
`SUB_REGISTER` / `SUB_REREGISTER` the Basestation sends (also after a
reconnect), naming the cell the radio is on.

```json
{"issi":2320001,"carrier":1530,"carrier_ext":264}
```

Server: accepts only a carrier the connection announced; keeps the last
report per ISSI for display. Ignored for an ISSI not registered on that
connection. Not used for routing. Only useful for display and logs, needed
mostly by Basestations that serve several cells on one connection.

### 5.3 `SERVICE_CELL_DIRECTORY` (0x1D)

Server → Basestation, extension `cell-directory`, only to a Basestation that
named the `cell-directory` capability in its last `SERVICE_BTS_INFO`. The
cells of every *other* Basestation the server knows, so the Basestation can
show its neighbours by name and online state, warn when values do not match,
and let its operator pick a neighbour from the list. It changes nothing on the
air and nothing in routing.

```json
{"cells":[
 {"id":"1000002/0","station":"1000002","cell":0,"online":true,
  "mcc":232,"mnc":5,"carrier":1530,"carrier_ext":264,"location_area":1,
  "ms_txpwr_max_dbm":35,"rxlev_access_min_dbm":-100,
  "service_details":{"registration":true,"voice_service":true},
  "neighbours":[{"mcc":232,"mnc":5,"carrier":1528,"carrier_ext":264,"location_area":2}]},
 {"id":"1000003/0","station":"1000003","cell":0,"online":false,"last_seen_ms":1793689200000,
  "mcc":232,"mnc":5,"carrier":1534,"carrier_ext":264,"location_area":1}]}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `cells` | yes | 0 to 256 entries, online cells first, then sorted by station and cell |
| `id` | yes | global cell id `<station>/<cell>` |
| `station` | yes | the Basestation's Brew login (without authentication: the first 8 hex digits of its connection id) |
| `cell` | yes | the cell number from `SERVICE_BTS_INFO` |
| `online` | yes | `true` while a connection announces the cell |
| `last_seen_ms` | no | offline cells: when the station went away (Unix time, ms) |
| `mcc`, `mnc`, `carrier`, `carrier_ext`, `location_area` | yes | as in section 4 |
| `ms_txpwr_max_dbm`, `rxlev_access_min_dbm`, `service_details`, `neighbours` | no | as the station reported them (5.1.1); absent = not reported |

Server:

- Sends the list to a capable Basestation right after each of its
  `SERVICE_BTS_INFO`, and to every capable Basestation whenever the list
  changes (another station announces something new, connects or goes). The
  same announcement again sends nothing to the others.
- Leaves out the recipient's own cells.
- Keeps the cells of a station with a Brew login as offline after its last
  connection closes, until it announces again; at most 64 such stations, the
  oldest forgotten first. Stations without a login have no stable name and
  are dropped when they go. Offline cells serve nothing (section 5.1).
- Two connections announcing the same cell both appear.

Basestation:

- Keeps the last list; a malformed message is dropped and the previous list
  stays; a single bad entry is left out. Forget the list on reconnect (a new
  one follows the announcement).
- Matching a neighbour entry to a directory cell: same `mcc`, `mnc`,
  `carrier`, downlink band and offset (`carrier_ext` bits 9 to 4, see the cell
  key in section 4) and `location_area`, where an element the entry leaves out
  is the serving cell's own (table 18.64 notes 1 and 2).
- Useful checks (FlowStation shows them as warnings, it never changes the
  config by itself):
  - the directory cell does not list this cell back: radios there are not
    told about this cell (the MS may use the D-NWRK-BROADCAST neighbour list
    to choose which channels to scan, clause 18.3.4.1), so they may not find
    it in time;
  - the entry's minimum RX access level / maximum MS transmit power (absent:
    the serving cell's own, note 2) differs from what the cell broadcasts:
    the MS then computes C2 with wrong values (clause 23.7.1.2);
  - the entry's BS service details (absent: the serving cell's own) differ.
- Picking a neighbour from the list fills in carrier, band plan, LA, the
  network when it is not the Basestation's own, the two levels (as table
  18.57 / 21.65 elements) and the service details. The cell identifier,
  reselection types, "neighbour cell synchronized" and cell load are local
  choices and stay with the operator.

## 6. Announced reselection: the relay (`handover-v1`)

Used when a radio on A sends U-PREPARE naming a neighbour cell (clause
18.3.4.7.5) that A does not serve itself. A U-PREPARE without a cell (type 3,
clause 18.3.4.7.4) is answered by A alone and needs no message.

```mermaid
sequenceDiagram
    participant MS as Radio
    participant A as A (serving)
    participant S as Server
    participant B as B (target)
    MS->>A: U-PREPARE (cell, registration)
    A->>S: SERVICE_HO_FORWARD_REG (tid 7)
    S->>B: SERVICE_HO_FORWARD_REG (tid 41)
    B->>S: SUB_REGISTER (ISSI moves to B, keeps groups)
    S->>B: GROUP_TX of the running call (late entry)
    B->>S: SERVICE_HO_RESULT (tid 41, status 0, MM accept)
    S->>A: SERVICE_HO_RESULT (tid 7, status 0, MM accept)
    A->>MS: D-NEW-CELL (MM accept)
    MS->>B: U-RESTORE, call goes on
```

### 6.1 `SERVICE_HO_PREPARE` (0x15) and `SERVICE_HO_FORWARD_REG` (0x16)

A → server → B. `0x15` when the U-PREPARE carries no registration, `0x16`
when it carries one (forward registration, an MM U-LOCATION UPDATE DEMAND).

```json
{"transaction_id":7,"issi":2320001,"target_carrier":1530,"target_carrier_ext":264,
 "target_location_area":1,"sdu":"a1b2c0","sdu_len_bits":18}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `transaction_id` | yes | u32 chosen by the sender, unique among its open requests, echoed in the result |
| `issi` | yes | the radio |
| `target_carrier`, `target_carrier_ext` | yes | the target cell (section 4) |
| `target_mcc`, `target_mnc` | no | default: the sender's own network from its `SERVICE_BTS_INFO`. The server always fills them in towards B |
| `target_location_area` | no | the LA from A's neighbour entry (clause 18.5.17). Carriers are reused across a network; when given, only a cell in that LA matches |
| `sdu`, `sdu_len_bits` | `0x16` only | the MM PDU from U-PREPARE as received |
| `call` | no | `{"gssi":N}`: the group call the radio listens to on A, when A offers type 1 (section 6.4) |

Server, on a request from A:

1. Ignore it without an answer unless A is a Basestation that announced
   `handover-v1` (it could not read an answer).
2. Drop a repeat (same A, same `transaction_id` still open). At most 32 open
   requests per A.
3. Look up the target: by `(mcc, mnc, carrier, carrier_ext)`, and when
   `target_location_area` is given, only a cell with that LA. Answer A at once
   with status 2 (section 6.2) when:
   - A announced no cells: reason `no_network`;
   - no Basestation announced the cell: `unknown`;
   - the cell is A's own: `own_cell` (A handles its own cells);
   - the target did not announce `handover-v1`: `not_capable`.
4. Forward the same message type to B with the server's **own**
   `transaction_id` (ids of different A cannot clash at B), `target_mcc` /
   `target_mnc` filled in, `target_location_area` (A's, or the LA B
   announced for the cell), and `sdu` / `call` unchanged. A malformed `call`
   is dropped with a warning; the request goes on without it.
5. Wait for B's answer up to the handover timeout (brew-server
   `[handover] timeout_ms`, default 2000 ms). It must be below A's own
   fallback (FlowStation: 3 s) and below the radio's T370 of 5 s (clause
   18.6.2; 3 s towards neighbours recommended for expedited reselection,
   clause 18.3.4.5.6b note 1). No answer in time: status 3 to A; a late
   answer from B is dropped.
6. B disconnects while the request waits: status 2 reason `gone` to A at
   once. A disconnects: its open requests are dropped.

B, on a request:

- `0x16`: hand the MM PDU to its MM as if received from the radio on the
  target cell. MM's answer (D-LOCATION UPDATE ACCEPT or REJECT) is not sent on
  B's air but returned in the result: status 1 for a reject, else 0. The
  registration makes B send `SUB_REGISTER` for the ISSI as usual, which moves
  the radio to B on Brew and brings it into its running group calls by late
  entry before the radio arrives.
- `0x15`: answer status 0 at once (nothing to register).
- Do not deregister a radio that seems not to arrive: an idle radio sends
  nothing on arrival, and one that did not come registers again where it is
  (clause 16).

### 6.2 `SERVICE_HO_RESULT` (0x17)

B → server → A, or server → A.

```json
{"transaction_id":7,"issi":2320001,"status":0,"sdu":"0f80","sdu_len_bits":9}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `transaction_id` | yes | towards B's answer: the server's id; towards A: A's own id again |
| `issi` | yes | the radio |
| `status` | yes | 0 ok, 1 rejected by the target's MM, 2 no target (server only), 3 timeout (server only) |
| `reason` | with status 2 | `gone`, `unknown`, `own_cell`, `not_capable`, `no_network` |
| `sdu`, `sdu_len_bits` | no | B's MM answer, for D-NEW-CELL / D-PREPARE-FAIL |
| `channel` | no, status 0 only | type 1, section 6.4 |

Server: only the target of a request may answer it; anything else, and a
result for no open request, is dropped. The answer is relayed with A's
`transaction_id`, everything else unchanged. A malformed `channel` or one with
another status is dropped with a warning and the result relayed without it.

A, on the result (clauses 18.3.4.7.5, 18.3.4.7.6, 18.4.1.4.3):

| Result | A sends the radio |
| --- | --- |
| status 0 with `sdu` | D-NEW-CELL with B's MM answer |
| status 0 without `sdu` (`0x15`) | D-NEW-CELL |
| status 1 | D-PREPARE-FAIL with B's MM reject |
| status 2 reason `gone` | D-PREPARE-FAIL (the target is not available, do not send the radio there) |
| status 2 other reasons, status 3, nothing within A's fallback | D-NEW-CELL without an MM answer, as without the extension |

After status 0, A lets the radio go **without** `SUB_DEREGISTER`: B already
owns the ISSI. After D-PREPARE-FAIL the radio stays on A, but B may have
registered it already; A registers the ISSI again (`SUB_REGISTER` with its
groups), so calls and SDS keep reaching A. A radio that got B's accept in
D-NEW-CELL and never reaches B registers again wherever it is (clause 16).

### 6.3 Roaming kick

A server that kicks stale registrations on old Basestations (brew-server
`[roaming]`) skips an ISSI while its handover is open and for a guard time
after it succeeded (brew-server: `kick_delay_ms + timeout_ms`). Failed,
timed-out and no-target handovers do not count.

### 6.4 Type 1 (optional fields)

Announced type 1 (clause 18.3.4.7.5, "follow MAC channel change") moves a
listening radio straight onto B's traffic channel, without restore
signalling. Synchronized cells are not needed (the radio takes timing from its
own scan of B, clause 23.5.4.3.1).

- A adds `"call":{"gssi":N}` to `SERVICE_HO_FORWARD_REG` when the radio
  listens to exactly one group call (not as talker) and B's band plan is A's.
- B (if it supports type 1) counts the radio as a listener of that group's
  call, brings it up, and answers within 1 s with
  `"channel":{"call_id":N,"carrier":N,"timeslot":N,"usage":N}`: B's call
  identifier (0 to 16383), carrier (0 to 4095, in A's band plan), timeslot 1
  to 4 in B's numbering, usage marker 4 to 63.
- A, on `channel`: D-INFO with B's call identifier on the call's STCH when it
  differs (clause 18.3.4.7.5 note 7), then D-NEW-CELL "follow MAC channel
  change" with a MAC channel allocation for B's channel ("cell change flag",
  clause 23.5.4.1). Without `channel`, or when the grant cannot go out in
  time, A sends type 2 ("change channel immediately").

Both fields are optional in every direction: a server passes them unchanged,
an older one drops them as unknown fields, and every combination falls back
to type 2.

## 7. Unannounced cell change (`ms-moved`)

When a radio sends `SUB_REGISTER` through B while it is registered through A,
and no handover for it to B was prepared through the server, A does not know
it left. The server, in this order:

1. moves the radio's individual calls (section 8.1, `call-restore`);
2. updates routing (the newest registration wins) and does late entry for B
   (section 9);
3. sends `SERVICE_MS_MOVED` to A, if A announced `ms-moved`;
4. ends every group over through A in which the radio is the talker, if B
   announced `handover-v1`: as if A had sent `GROUP_IDLE` (the listeners get
   `GROUP_IDLE`, the floor is free). A's own later `GROUP_IDLE` for it finds no
   call and is ignored.

Messages from one connection are handled in order, so B's `GROUP_TX` for the
same radio, sent after its `SUB_REGISTER`, finds the floor free.

### 7.1 `SERVICE_MS_MOVED` (0x19)

Server → A.

```json
{"issi":2320001}
```

A ends an over the radio talks in (as on uplink inactivity), then drops the
radio **without** `SUB_DEREGISTER` (B owns the ISSI). A group with nobody left
on A releases its traffic channel. Ignored for a radio A is sending away
itself (prepared handover in flight) or has already dropped.

### 7.2 Without the extension

A server without `ms-moved` sends nothing: A ends the over on its uplink
inactivity timer, as before. The over is only ended by the server when B
speaks `handover-v1`, that is a B that grants the moved talker.

### 7.3 B grants the moved talker

Air interface only, no Brew message, but part of the `handover-v1` contract:
when the radio that is the current network talker of a running over asks for
the floor on B (U-SETUP joining the call, U-TX DEMAND, U-CALL RESTORE with
"request to transmit"), B grants it instead of "granted to another user". The
SwMI decides who transmits (clause 14.5.2.2.1 a)) and it is the same talker.
B forgets the network session of the old over, so the `GROUP_IDLE` of step 4
does not end the new one.

### 7.4 `SERVICE_MS_RESELECTION` (0x1A)

A → server, extension `ms-reselection`. Tells the server how a radio left,
for the cell change log only. The server does not route by it.

```json
{"issi":2320001,"type":"announced_type_3"}
```

| `type` | A sends it when | Clause |
| --- | --- | --- |
| `announced_type_1` | its D-NEW-CELL "follow MAC channel change" went out | 18.3.4.7.5, table 18.43 |
| `announced_type_2` | it sent D-NEW-CELL "change channel immediately" after a U-PREPARE naming a cell | 18.3.4.7.5 |
| `announced_type_3` | it sent D-NEW-CELL after a U-PREPARE without a cell | 18.3.4.7.4 |
| `unannounced` | `SERVICE_MS_MOVED` for a radio that had a circuit mode call on A and got no D-NEW-CELL from A in the last 10 s | 18.3.4.7.3, figure 18.6 |
| `undeclared` | as `unannounced`, without a circuit mode call on A | 18.3.4.7.2 |

- "Circuit mode call on A" is A's view: party of a connected individual call,
  talker of a group call, or affiliated to a group with a call on a traffic
  channel of A (hang time included).
- D-PREPARE-FAIL is not a reselection and is not reported.
- `unannounced` / `undeclared` need `ms-moved` (otherwise A is never told).
- Server: a report completes the ISSI's newest move away from that
  Basestation when that move is at most 10 s old and has no category yet, or
  waits up to 10 s for it (a type 3 answer comes before the radio registers
  elsewhere; with a forwarded registration B registers before A's
  D-NEW-CELL). An announced type replaces `unannounced` / `undeclared`, never
  the other way round. Unknown `type` values are ignored, so later
  Basestations may name more.

## 8. Individual calls across Basestations (`call-restore`)

Brew individual calls are bound to the connections that set them up. A radio
in an individual call that changes cells restores it on the new cell with
U-CALL RESTORE, giving the old call identifier and the other party (clause
14.5.1.2.4). B never saw the call, so the server moves it.

```mermaid
sequenceDiagram
    participant MS as Radio
    participant A as A (old)
    participant S as Server
    participant B as B (new)
    participant P as Other party
    MS->>B: U-LOCATION UPDATE DEMAND (service restoration roaming)
    B->>S: SUB_REGISTER
    S->>A: CALL_RELEASE cause 14 (A releases its leg, says nothing)
    MS->>B: U-CALL RESTORE (old call id, other party)
    B->>S: SERVICE_CALL_RESTORE {"issi","peer"}
    S->>B: SERVICE_CALL_RESTORE {"issi","peer","uuid","duplex","priority","floor"}
    B->>MS: D-CALL RESTORE (B's call id, channel)
    Note over B,P: voice and call control go on between B and P
```

### 8.1 At the registration

When a radio registers through B and B announced `call-restore`, every
individual call between the radio and another Brew party whose radio side is
on A moves: the radio's side of the call is B's connection from now on.
Not moved: calls bridged to SIP (their media is bound to the connection),
calls in which the other party is on B too.

For each moved call:

1. A gets `CALL_RELEASE` with cause 14, "SwMI requested disconnection"
   (table 14.55). A Basestation releases its leg locally and sends no release
   back for a network release with this cause. Anything A still sends for the
   call is ignored: only the connections in the call control it.
2. A restore window starts, 8 s in brew-server (project value, not an ETSI
   timer: the radio waits T306, 4 s to 6 s, for D-CALL RESTORE, clause 14.6).
   When it ends without a restore, the other party gets `CALL_RELEASE` with
   cause 19, "call restoration of the other user failed" (table 14.55).
3. The call ends the same way at once, before the window, when the radio
   shows it has given the call up:
   - B sends `SERVICE_CALL_NOT_RESTORED` (section 8.3) for the radio;
   - the radio sets up a new individual call through B: after a cell change
     the MS sends no call related signalling for the old call other than
     U-CALL RESTORE (clause 14.5.1.2.4), so a new call means the old one is
     gone. The release reaches the other party before the new setup.

### 8.2 `SERVICE_CALL_RESTORE` (0x1B)

Request, B → server, when a radio sends U-CALL RESTORE for an individual call
(basic service information point-to-point, note 3 to table 14.22) that B does
not hold:

```json
{"issi":2320972,"peer":2320997}
```

`peer`: the U-CALL RESTORE's other party SSI, 0 for the dummy address
(matches any moved call of the radio). Optional, default 0.

Answer, server → B, same type:

```json
{"issi":2320972,"peer":2320997,"uuid":"5a7c22f6-3c1e-4b8e-9d0a-1f2e3d4c5b6a","duplex":true,"priority":0,"floor":0}
```

or `{"issi":2320972,"peer":2320997}` without `uuid` when there is no such
call.

| Field | Meaning |
| --- | --- |
| `peer` | the other party of the found call (the request's `peer` when none was found) |
| `uuid` | the Brew call's UUID; B continues the call under it |
| `duplex` | duplex or simplex |
| `priority` | 0 to 15, the call's priority |
| `floor` | for simplex: the ISSI holding the floor on the network (from `SIMPLEX_GRANTED` / `SIMPLEX_IDLE`), 0 for nobody |

Server: only from a Basestation that announced `call-restore`, otherwise
ignored. If the radio is registered through B but its calls are still held on
another connection (the request came before the registration was handled),
the request moves them first (section 8.1). A found call leaves the restore
window.

B, on the answer (clause 14.5.1.2.4, table 14.6): sets the call up on a
traffic channel of its own and answers the radio with D-RESTORE-ACK carrying
D-CALL RESTORE: "call identifier" = the one the radio restored, "new call
identifier" = B's own when it differs, a layer 2 channel allocation always.

| Case | Transmission grant in D-CALL RESTORE | Brew |
| --- | --- | --- |
| Duplex | granted | – |
| Simplex, the other party holds the floor | granted to another user; a transmit request is queued and granted when the other party stops | – |
| Simplex, floor free or the radio's own, radio asks to transmit | granted | `SIMPLEX_GRANTED` if the network had it free |
| Simplex, radio does not ask to transmit | not granted | `SIMPLEX_IDLE` if the network had it as the radio's |

No answer within 2 s, no call, or no free channel: B rejects the restore
(D-RELEASE "call restoration of the other user failed", carried as
D-RESTORE-FAIL). A late answer naming a call makes B end that call on Brew
(`CALL_RELEASE` cause 19). A repeated U-CALL RESTORE replaces the parked one
without asking again.

### 8.3 `SERVICE_CALL_NOT_RESTORED` (0x1C)

B → server, only to a server that offered `call-restore`. Sent after B's
D-LOCATION UPDATE ACCEPT for a location update of type "roaming" (000):

```json
{"issi":2320972}
```

A radio with a circuit mode call registers with "service restoration
roaming" (100), otherwise with "roaming" (clause 16.4 a)), so "roaming" means
the radio has no call left to restore. Not sent for "service restoration
roaming" or "demand location updating" (110, the answer to a D-LOCATION
UPDATE COMMAND, which says nothing about calls).

Server: only from a Basestation that announced `call-restore`; ends at once
(cause 19 to the other party) a call that moved to that Basestation for that
radio and waits for its restore. Otherwise ignored; a report that arrives
before the registration changes nothing and the window still applies.

### 8.4 Without the extension

A server that does not offer `call-restore` gets no request; B rejects the
restore as before. A Basestation that does not announce the capability keeps
its calls where they are: A ends the call when the radio's uplink stays
silent.

### 8.5 Calls between two radios (`call-handoff`)

An individual call between two radios of one Basestation is local: the
server never sees it. Sections 8.1 to 8.3 cannot move it, and a call between
radios on two Basestations would stay on Brew when one radio comes to the
other's Basestation. `call-handoff` covers both.

**One radio leaves (A holds the call, the radio restores on B).** B asks with
`SERVICE_CALL_RESTORE` as in 8.2. The server finds no call, the peer is
registered on A, and A announced `call-handoff`: the server asks A instead of
answering.

```mermaid
sequenceDiagram
    participant MS as Radio (moved)
    participant B as B (new)
    participant S as Server
    participant A as A (holds the call)
    participant P as Peer radio on A
    MS->>B: U-CALL RESTORE (A's call id, peer)
    B->>S: SERVICE_CALL_RESTORE {"issi","peer"}
    S->>A: SERVICE_CALL_HANDOFF {"issi","peer"}
    A->>S: SERVICE_CALL_HANDOFF {"issi","peer","uuid","calling","duplex","priority","floor"}
    S->>B: SERVICE_CALL_RESTORE {"issi","peer","uuid","duplex","priority","floor"}
    B->>MS: D-CALL RESTORE (B's call id, channel)
    Note over B,P: voice and call control between B and A under uuid; P noticed nothing
```

Request, server → A:

```json
{"issi":2320972,"peer":2320980}
```

`issi`: the radio that restores on B; `peer`: the other party, a radio of A.

Answer, A → server, same type:

```json
{"issi":2320972,"peer":2320980,"uuid":"0b5f1d2e-9a47-4c1e-8c55-3e1f00c0ffee","calling":2320980,"duplex":true,"priority":0,"floor":0}
```

or `{"issi":…,"peer":…}` without `uuid` when A holds no such call.

| Field | Meaning |
| --- | --- |
| `uuid` | a new Brew call UUID chosen by A; the call runs under it from now on |
| `calling` | the calling party's ISSI (`issi` or `peer`) |
| `duplex`, `priority` | as in 8.2 |
| `floor` | simplex: the ISSI holding the floor, 0 for nobody |

A, on the request: finds the active local call between the two radios. The
moved radio's leg ends without signalling (it is on B now); a talker's
permission ended at the break (clause 14.5.1.2.4), so a simplex floor it held
is released as on U-TX CEASED and the peer hears D-TX CEASED. The peer's leg
stays on its traffic channel, its downlink now from Brew. Voice from the
peer's channel goes out under `uuid`.

A duplex local call whose moved leg goes silent is held for 8 s (project
value, the server's restore window) instead of being released at once, so the
request can still find it. When the radio is heard on its leg again the hold
ends; when no request comes, the call is released as before.

Server, on the answer: only from the Basestation it asked, for an open
request. With `uuid` it records a private call between A (the peer's side)
and B (the moved radio's side), calling party from `calling`, and answers B's
request with it as in 8.2. Without `uuid` it answers B "no call". No answer
within 1.5 s (below B's 2 s, section 10): B gets "no call". A late answer
with `uuid` gets `CALL_RELEASE` cause 19 back, so A ends the leg it bridged.

**One radio comes to its peer's Basestation (the call runs between A and
B, the radio on A registers on B where the peer is).** At the registration
(8.1) the server sends A `CALL_RELEASE` cause 14 as usual and stops listening
to A for the call, but sends B nothing: B announced `call-handoff` and joins
the call itself. On the radio's U-CALL RESTORE, B finds its own network call
with that radio and peer, gives the radio a channel of this call (duplex: a
channel of its own, cross-connected with the peer's; simplex: the peer's
channel) and answers D-CALL RESTORE (clause 14.5.1.2.4). It then ends the
Brew call with `CALL_RELEASE` cause 14; the call is local again. B sends no
`SERVICE_CALL_RESTORE`. When the radio does not restore within the window,
or B reports `SERVICE_CALL_NOT_RESTORED`, the server sends B `CALL_RELEASE`
cause 19 for the peer.

Without `call-handoff` on either Basestation everything stays as in 8.1 to
8.4: a local call is not found and B rejects the restore; a radio that comes
to its peer's Basestation keeps its call on A until A releases it.

## 9. Late entry (required for group calls)

Not a message, but a server rule the relay depends on: when a connection
sends `SUB_REGISTER`, `SUB_REREGISTER` or `SUB_AFFILIATE`, the server adds it
to every running group call to the ISSI's groups that does not reach it yet,
and sends it that call's `GROUP_TX` (in the connection's own message layout)
before any further voice frame. Federation links, the talker's own connection
and connections already in the call are skipped, except a Terminal connection
whose ISSI joined a group it was not in before: it gets the call's `GROUP_TX`
again even when it is already in the call (it may have been sent the call
while not in the group, by broadcast routing or before leaving and rejoining
the group in the same over, and dropped the header then).

A target Basestation that registers the radio (forward registration, or the
radio's own registration after an unannounced change) is then in the call
before or right when the radio arrives, and a listener hears the rest of the
over. Without late entry it would hear nothing until the next over.

## 10. Timers

| Timer | Value | Where | Basis |
| --- | --- | --- | --- |
| Handover relay timeout | 2000 ms (configurable) | server | below A's fallback and T370 |
| A's D-NEW-CELL fallback | 3 s | A | below T370 = 5 s (clause 18.6.2) |
| Type 1 answer / grant | 1 s each | B / A | then type 2 |
| Restore of a group call on B | 5 s | B | within T307, 2 s to 8 s (clause 14.6) |
| Answer to `SERVICE_CALL_RESTORE` | 2 s | B | within T306, 4 s to 6 s (clause 14.6) |
| Answer to `SERVICE_CALL_HANDOFF` | 1.5 s | server | below B's 2 s |
| Hold of a local duplex call whose leg went silent | 8 s | A | the restore window |
| Individual call restore window | 8 s | server | longer than T306 |
| `ms-reselection` pairing | 10 s | server and A | project value |
| Roaming kick guard after a handover | `kick_delay_ms + timeout_ms` | server | project value |

## 11. Backward compatibility

| Server | Basestation | Result |
| --- | --- | --- |
| no extensions (TetraPack, Brandmeister, older brew-server) | with extensions | no header, so the Basestation sends nothing new; calls and cell changes as plain Brew |
| with extensions | without (older FlowStation, other Basestations) | ignores the header; the server sends it nothing new (no capability); plain Brew |
| `bts-info` only | with extensions | only `SERVICE_BTS_INFO`; no capability announced, so no HO or `ms-moved` messages |
| with extensions | A with, B without `handover-v1` | A's requests to B's cells get status 2 `not_capable`; A answers as without the extension; no over ended for a talker moving to B |
| with extensions | A without `ms-moved` | no `SERVICE_MS_MOVED`; A ends overs on uplink inactivity |
| with extensions | B without `call-restore` | individual calls stay on A and end there as before |
| with extensions | A or B without `call-handoff` | local calls between two radios end when one leaves; a call over Brew stays on Brew |
| without `cell-directory` | with | the Basestation gets no list; its neighbour list works as configured, only without names and checks |
| with `cell-directory` | older Basestation | no capability, no list; the server lists its cells to the others without the optional fields |
| with `group-access` | without | the server still records no affiliation for a radio the group does not admit and drops its group calls, but the Basestation lets it attach and talk locally |

Every new field is optional for the receiver, and unknown fields and types
are ignored, so a newer side can always talk to an older one.

## 12. Group access (`group-access`)

Not about cell changes, but negotiated the same way. The server keeps, per
group, who may use it; the Basestation enforces it on the air, so a radio
that may not use a group is refused before it attaches or talks, and also
on calls that stay local to one Basestation.

### 12.1 The rule per group

- `mode` `allow` with `issis`: only these ISSIs may attach (and listen);
  `block`: every ISSI but these. An empty `issis` admits everyone.
- `rx_only` `true`: radios listen only; with `rx_only_issis` empty that is
  every radio, otherwise only the listed ones.
- `talk_issis` (optional, absent = empty): when not empty, only these ISSIs
  may talk; every other admitted radio listens. The server sends it with
  `rx_only` `false`.
- The server's ISSI groups (named lists of radios in its config) never
  appear here: the server writes their ISSIs into `issis`, `rx_only_issis`
  and `talk_issis`.
- An ISSI may *talk* (start a call on the group, get the floor) when it is
  admitted, in `talk_issis` if that list is not empty, and not listen-only.
- Emergency calls (call priority 15, "pre-emptive priority 4 (Emergency)", table 14.46) always pass.
- A group without an entry is open.
- Managed talkgroups (server option): only the listed groups may be used at
  all; every other group is refused for every radio (emergency calls pass).
  Groups of a visitor's home network ((V)GSSIs, section 12b) are not checked
  against the list.

### 12.2 `SERVICE_GROUP_ACCESS` (0x1F)

Server → Basestation, extension `group-access`, only to a Basestation that
named the `group-access` capability in its last `SERVICE_BTS_INFO`. The whole
table each time; open groups are left out, so `{"groups":[]}` opens all.

```json
{"groups":[
 {"gssi":2321,"mode":"allow","issis":[2320972,2321100],"rx_only":false,"rx_only_issis":[]},
 {"gssi":9,"mode":"block","issis":[4013],"rx_only":true,"rx_only_issis":[2320972]},
 {"gssi":2324,"mode":"allow","issis":[],"rx_only":false,"rx_only_issis":[],"talk_issis":[2320972,2320973]}]}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `groups` | yes | 0 to 4096 entries, sorted by GSSI |
| `gssi` | yes | 1 to 16777215 |
| `mode` | no | `allow` (default) or `block` |
| `issis`, `rx_only_issis`, `talk_issis` | no | ISSIs, 1 to 16777215 each; absent = empty. `talk_issis` is only sent when not empty; a Basestation that does not know it lets every admitted radio talk locally, and the server still drops the call of a radio that is not listed |
| `rx_only` | no | default `false` |
| `managed` | no | `true`: managed talkgroups, only the groups in `listed` may be attached and talked on; absent or `false` = not managed |
| `listed` | no | with `managed`: the listed GSSIs (1 to 16777215, at most 4096) |

With managed talkgroups on, the server adds `"managed":true` and
`"listed":[9,91,2321]` to the same message. A Basestation that does not know
the two fields ignores them; the server still refuses the other groups for
it (no affiliation recorded, group calls dropped).

Server:

- Sends the table to a capable Basestation right after each of its
  `SERVICE_BTS_INFO`, and to every capable Basestation whenever it changes.
- Enforces the rules on its side too, for Basestations without the
  capability: records `SUB_AFFILIATE` only for admitted ISSIs and drops a
  `GROUP_TX` from an ISSI that may not talk (not for emergency calls).

Basestation:

- Keeps the last table; a malformed message is dropped and the previous
  table stays; a single bad entry is left out (that group stays open).
  Forget the table on reconnect (a new one follows the announcement).
- Attachment of a group the radio may not use (U-ATTACH/DETACH GROUP
  IDENTITY, or the group identity location demand of U-LOCATION UPDATE
  DEMAND): refuse it in the acknowledgement, with group identity
  accept/reject = 1 (table 16.44) and the group in the group identity
  downlink with a group identity detachment downlink reason (clause 16.8.2;
  in the location update accept, clause 16.10.23). FlowStation uses
  "Temporary 1 detachment" (table 16.52; the values are network dependent):
  the rules can change, and an MS should not retry a group detached
  permanently. Detachments are never refused.
- U-TX DEMAND from a radio that may not talk: an individually addressed
  D-TX GRANTED "transmission not granted" (clause 14.5.2.2.1 b), table
  14.80); the radio stays in the call.
- Group U-SETUP from a radio the group does not admit, or from a listen-only
  radio when no call runs: D-RELEASE. ETSI names no disconnect cause for
  this; FlowStation uses "Requested service not available" (table 14.55).
- Group U-SETUP from a listen-only radio while a call runs (late entry): it
  joins to listen; its individually addressed D-CONNECT says "not allowed to
  request for transmission" (transmission request permission = 1, clause
  14.8.43, table 14.81) and does not grant it the floor.
- The rules are per group, so a multi-cell Basestation applies them on
  every cell.

### 12.3 Terminals (apps)

A Terminal-mode login (one subscriber, e.g. the TETRA app) can get the
table for its own ISSI, so it can show which of its groups it may not join
or only listen to. It enforces nothing; the server refuses as in 12.2.

- brew-server offers `group-access` on the 101 of every Terminal upgrade
  (`X-Brew-Extensions: group-access`, plus `mni` while Multi
  Network is on). A terminal that sees no `group-access` sends nothing
  (TetraPack, older servers).
- The terminal takes up the offer by sending an empty
  `SERVICE_GROUP_ACCESS` (`{}`) after its `SUB_REGISTER`.
- The server answers with `SERVICE_GROUP_ACCESS` and sends it again on every
  change. Instead of the lists it carries the result of 12.1 for the ISSI(s)
  registered through that connection, so the terminal learns nothing about
  other radios:

  ```json
  {"groups":[{"gssi":2321,"access":"refused"},{"gssi":9,"access":"listen"}]}
  ```

  `refused`: the terminal may not attach to the group; `listen`: it may
  listen but not talk. Groups open to it are left out. With managed
  talkgroups the server adds `"managed":true` and `"listed"` as in 12.2; a
  group not in `listed` is refused too (groups of a visitor's home network
  excepted, 12.1).
- A Basestation login may take up the offer the same way (the app logged in
  as a Basestation, which has no cells to announce): it gets the verdicts for
  the ISSIs registered through it, not the lists. A station that announced
  `group-access` in its `SERVICE_BTS_INFO` gets the whole table (12.2)
  instead. From a peer the empty message is ignored, and a connection that
  never sent it gets none.

### 12.4 Emergency clear (`emergency-clear`)

A dispatcher can end the emergency (SOS) of an app from the dashboard. The
app switches its SOS mode off, shows it and confirms it to the server. It is
a Brew extension between server and app only: no air-interface content.

| Item | Rule |
| --- | --- |
| Name in `X-Brew-Extensions` | `emergency-clear` |
| Offer | on the 101 of every Terminal upgrade (`group-access[, mni], emergency-clear, status-msg`); never to a Basestation |
| Acceptance by the app | an empty `SERVICE_EMERGENCY_CLEAR` (`{}`) after its `SUB_REGISTER`. Only then does the server send the message to that connection; the acceptance ends with the connection |
| Message type | `SERVICE_EMERGENCY_CLEAR` = `0x2A`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON like the other service messages |
| Server → app | `{"issi":2320997,"by":"dispatch"}`. `issi` is registered over this connection; `by` is a short free text for the display and may be missing |
| App → server (confirmation) | `{"issi":2320997,"cleared":true}`; `cleared` is `false` when no SOS was active |
| Unknown fields | ignored on both sides |

What the server does on "End emergency" (`POST /api/emergencies/clear`
`{"issi":N}`, right "DGNA & Radio actions" sending):

- App that accepted: sends the message above → result `sent`; the answer
  carries the app's confirmation (`cleared`, waited for up to 3 s).
- App that did not accept (older or other app): sends nothing → `unsupported`.
  Such an app may key up again at once; the server does not block it, so a
  real new emergency is never refused.
- Radio at a Basestation: `ClearEmergency { issi }` over the control channel
  to the station it is registered on and to every station reporting an alarm
  for it → `station` (`no_control` without a control channel).
- In every case the running emergency calls (priority 15) of the ISSI end:
  `CALL_GROUP_IDLE` / `CALL_RELEASE` to the other participants with cause 14
  ("SwMI requested disconnection", TS 100 392-2 V3.10.1 clause 14.8.18).
- A radio at a Basestation stays in the emergency list after that, marked as
  ended by dispatch, until its next ordinary call (a `GROUP_TX` or setup
  with a priority below 15 from its station), until `POST
  /api/emergencies/dismiss` `{"issi":N}` or 4 hours after its last alarm or
  emergency call: TS 100 392-2 V3.10.1 has the status "Emergency" (clause
  14.8.34) and call priority 15 (clause 14.8.12) but no message that takes a
  radio out of its emergency mode. `GET /api/emergencies` lists it with
  `"kind":"held"` and `"ended":true|false`; consoles get it in
  `SERVICE_EMERGENCY` like any other. An over of another radio on the same
  group with priority 15 is an answer and is not held.
- With `[emergency] end_text = "de" | "en"` and `sender_issi` set, that radio
  gets a text message from `sender_issi` (SDS-TL text, protocol identifier
  0x82, Latin 1, no report asked). Apps get none.
- With `[emergency] ended_minutes` (1 to 240; 0 = off, the default) a held
  entry that dispatch ended leaves the list that many minutes after *End
  emergency* and after its last emergency call: a further emergency call
  takes `"ended"` back and starts the time over. A new alarm is a new
  emergency without a run-out.
- An emergency of a radio behind a federation peer is ended on its own
  server (`remote`, nothing done); `not_found` when the ISSI is not
  registered here and has no emergency here.

A `SERVICE_EMERGENCY_CLEAR` from a Basestation or a peer link is ignored, and
so is a confirmation for an ISSI not registered over that connection. A
server without the extension (TetraPack, older servers) offers nothing, and
an app without it behaves as before.

## 12a. ISSI check (`issi-check`)

Used by a server that connects to another Brew network as a Basestation
(brew-server Multi Network, `docs/Multi-Network.md`): before it registers one
of its own radios there, it asks whether that ISSI is in use there, so the
registration does not take the ISSI away from a radio of that network ("the
newest registration wins"). `0x20` to `0x23` are kept for the `mni`
extension (later).

### 12a.1 `SERVICE_ISSI_CHECK` (0x24)

Basestation → server, only when the server offered `issi-check`:

```json
{"query":[2320001,2320002]}
```

At most 256 ISSIs per message. The server answers with the same type:

```json
{"taken":[2320002],"free":[2320001]}
```

- Taken: registered on that server by any other connection (also learnt from
  a peer server). An ISSI registered by the asking connection itself is free.
- The asker registers only free ISSIs; it may ask a taken one again later
  (brew-server: after 5 minutes) and an unanswered one after 10 s.
- The answer is advice at that moment: a radio that registers there later
  still wins the ISSI.
- Without the extension (TetraPack, Brandmeister) nothing can be asked; the
  asker relies on a never-export list and on noticing the same ISSI talking
  there (brew-server shows both on the Multi Network page).

## 12b. Multi Network (`mni`)

A Basestation with radios from other networks (migration, TS 100 392-2
clause 16.4.1.1 case b)) tells its server which network an ISSI or a GSSI
belongs to. Without such a statement everything is in the server's own
network, as without the extension. The server keeps a radio of another
network (a visitor) apart from its own radios, keyed by network and ISSI, and
passes its registration and calls on to its home network. Nothing here is
defined by ETSI: it is all inside the SwMI. A network is named by its MNI
(MCC 10 bits, MNC 14 bits, clause 18.4.2.1 table 18.17).

All four messages need the `mni` offer and the `mni` capability. Unknown
fields are ignored, so later versions can add some.

### 12b.1 `SERVICE_NETWORKS` (0x20)

Server → Basestation, after its `SERVICE_BTS_INFO` and on every change (a
network added, removed, switched, a link up or down):

```json
{"this":{"mcc":901,"mnc":9999},"networks":[{"mcc":901,"mnc":1234,"name":"TetraPack","up":true}]}
```

`this` is the server's own network. Never credentials. A Basestation should
accept a migrating radio only from a network in the last list that is `up`,
and refuse the others (clause 16.4.1.1 b), cause "Migration not supported",
table 16.81).

### 12b.2 `SERVICE_MS_NETWORK` (0x21)

Basestation → server, right before the `SUB_REGISTER` of a radio of another
network:

```json
{"issi":2320972,"mcc":901,"mnc":1234}
```

- `issi` is the radio's own ISSI (from the second U-LOCATION UPDATE DEMAND),
  not the (V)ASSI it uses in the visited cell (clause 16.4.7.1).
- From then on, every subscriber message of this connection for this ISSI is
  about the visitor, until the connection deregisters it. The server's own
  radio with the same ISSI is not affected.
- An MNI that is the server's own, or one it has no link to, makes the radio
  one of the server's own (as without the message).
- The server registers the visitor in its home network and forwards its
  affiliations, deaffiliations and deregistration there. A visitor that
  registers on another Basestation of the same server moves there; the home
  network sees nothing of it. When a Basestation disconnects, its visitors
  are deregistered at home.

### 12b.3 `SERVICE_GROUP_NETWORK` (0x22)

Basestation → server, before a `SUB_REGISTER` / `SUB_AFFILIATE`, only for
groups that are not in the radio's own network:

```json
{"issi":2320972,"groups":[{"gssi":9,"mcc":901,"mnc":9999}]}
```

Without it, a radio's groups are in the radio's own network (a visitor's in
its home network).

- A radio of the server's own network migrated onto a cell of a linked
  network that attaches a group without an MNI is in the cell network's
  group (TS 100 392-2 clause 14.2.3); the Basestation names that network
  here. The server keeps the affiliation as that network's group (not its
  own group of the same number), registers and affiliates the radio over the
  link, and sends that network's calls on the group to the Basestation with
  `SERVICE_CALL_NETWORK`.
- brew-server: a visitor in a group of a third network (neither its home nor
  the server's) is noted in the log only.

### 12b.4 `SERVICE_CALL_NETWORK` (0x23)

Both directions, right before the `GROUP_TX` of a call on a group of another
network than the server's own:

```json
{"uuid":"…","group":{"gssi":909,"mcc":901,"mnc":1234}}
```

- Station → server: a visitor talks on a group of its home network. The
  server sends the call to that network and to the Basestations of the other
  visitors in the group (and into talkgroup pools that bridge it).
- Server → station: a call of another network's group, sent only to
  Basestations with a visitor in it; the `GROUP_TX` carries that network's
  GSSI. Later overs of the call keep its group.
- Without it a `GROUP_TX` is on the server's own group of that number (the
  same GSSI may exist in two networks). A cell that broadcasts another
  network's MNI must not play such a call as its own network's group: only
  on the (V)GSSI of a migrated radio of the server's network that attached
  it, else it drops it. The server, for its part, does not broadcast its own
  group calls (`route_without_affiliations`, the no-affiliation fallback) to
  a Basestation with the capability whose announced cells all carry another
  MNI, at least one of them a linked network's; such a Basestation gets them
  only through affiliations.
- Server → station, the Basestation's own MNI: where every cell the
  Basestation announced broadcasts one MNI that is neither the server's own
  nor a linked network's, the server takes that MNI as its own network (as
  it does for the radios, 12b.2). Before a `GROUP_TX` on a group of its own
  network (call set-up, late entry, talkgroup pool legs) it sends this
  message with the group and that MNI when the Basestation's radios have
  the group as that MNI's: for each radio there in the group, the MNI
  `SERVICE_GROUP_NETWORK` named for the group, else the one
  `SERVICE_MS_NETWORK` named for the radio, else the server's own. With no
  radio in the group (a broadcast) it is sent too. As soon as one radio has
  the group as the server's (a migrated radio on a (V)GSSI), nothing is
  sent and the call goes as without this rule. The Basestation then plays
  the call as its own group of that number instead of dropping it; it needs
  nothing new for this: it is the rule above ("a group of the network this
  cell broadcasts keeps its GSSI").
- The other network may answer an over from here with `GROUP_IDLE` at once
  (TetraPack does). The server still sends the rest of the over and its own
  end there, so the call does not hang on the far side.

For an individual call or SDS (before its `CALL_SETUP_REQUEST` or
`CALL_SHORT_TRANSFER`, `uuid` = that call's or SDS's id), the networks of
the parties, each only where it is not the server's own network:

```json
{"uuid":"…","calling":{"mcc":901,"mnc":1234},"called":{"mcc":901,"mnc":1234}}
```

- Station → server, `called`: the radio dialled a TSI of another network
  (TS 100 392-2 table 14.39). The server delivers to a visitor of that
  network on its own Basestations, else over its link to that network
  (refused while the link is down). Without `called` the called ISSI is in
  the server's own network: delivered here first, as without the
  extension.
- Server → station: before a call or SDS to a visitor, or from another
  network to one of the server's own radios, so the Basestation can show
  the calling party as a TSI. Only to Basestations with the capability.
- An individual call or SDS that comes in over the server's link to network
  X is taken only for a visitor from X or for one of the server's radios it
  registered in X.
- brew-server option "forward unknown targets" (per network, off by
  default): a call or SDS from a Basestation that nobody on the server takes
  goes once to that network; never back over a link, and the same calling /
  called pair a second time within 5 s is taken for a loop and refused. The
  SMS Center does not store such an SDS.
- A party that is on the server itself is never sent round a link: a
  visitor of the forwarding network, and one of the server's radios (or an
  app) it registered in the visitor's network, are delivered here. The far
  server would send the call back over the same connection, which a Brew
  server does not do.

### 12b.6 Terminals (apps)

A Terminal-mode login (one subscriber, e.g. the TETRA app) can use the same
messages for its own ISSI, so an app of another network is a visitor here and
an app of this network can join groups of a linked network.

- brew-server offers `mni` on the 101 of a Terminal upgrade too, while Multi
  Network is on (`X-Brew-Extensions: mni`). A terminal that sees
  no `mni` sends none of these messages (TetraPack, older servers).
- A terminal has no `SERVICE_BTS_INFO`. It takes up the offer by sending
  `SERVICE_MS_NETWORK` for its own ISSI right after connecting, before its
  `SUB_REGISTER`, with its home network; `"mcc":0,"mnc":0` means the server's
  own network. From then on the server treats the connection like a
  Basestation with the `mni` capability: it answers with `SERVICE_NETWORKS`
  (and sends it again on every change), takes `SERVICE_GROUP_NETWORK` and
  `SERVICE_CALL_NETWORK` from it, and sends it `SERVICE_CALL_NETWORK` before
  a call of another network's group or an individual call / SDS across
  networks.
- A visitor app is registered in its home network and its groups go there
  (without `SERVICE_GROUP_NETWORK` a group is in its home network). An app of
  this network names a group of a linked network with
  `SERVICE_GROUP_NETWORK`; that network's calls on it reach the app with
  `SERVICE_CALL_NETWORK` first.
- When the connection closes, its visitor leaves its home network, as with a
  Basestation that goes away.
- A terminal that never sent `SERVICE_MS_NETWORK` gets none of these messages,
  and its `SERVICE_GROUP_NETWORK` / `SERVICE_CALL_NETWORK` are ignored.

## 12i. Level in dBm (`rssi-dbm`)

`SERVICE_RSSI` (`0x10`, Basestation → server) carries the uplink level a
Basestation measured for a radio in dBFS at its receiver:
`{"issi":2260570,"rssi_dbfs":-42.3}`. A Basestation that knows what its
readings are in dBm (it has a measuring table for the cell's receive
settings) may add that, **only to a server that offers `rssi-dbm`**:

```json
{"issi":2260570,"rssi_dbfs":-42.3,"rssi_dbm":-85.0,"dbm_cont":true,"dbm_ant":true,"dbm_type":true}
```

| Field | Meaning |
|---|---|
| `rssi_dbfs` | as before, always there |
| `rssi_dbm` | the same level in dBm (mean power in the channel) at the reference point |
| `dbm_cont` | only when true: the reading lies outside the range the table was measured over; the value is continued from the outermost points, an estimate |
| `dbm_ant` | only when true: a correction for the path in front of the receiver is included (the reference point is not the receiver's input) |
| `dbm_type` | only when true: the table is one of the device type and was not measured on this device |

A Basestation leaves `rssi_dbm` out when no table applies (none measured, or
the receive settings changed since). The server then treats the reading as
dBFS only and must not keep showing an older dBm value for that radio. A
server never derives dBm itself from `rssi_dbfs` of this message.

## 12j. Time of a late SDS (`sds-time`)

A Basestation may keep text SDS that its radios send towards the network
while the Brew connection is down, and send them once it is back (FlowStation
does: text messaging only, protocol identifiers `0x02`, `0x09` and the
SDS-TRANSFER of `0x82` / `0x89`, ETSI TS 100 392-2 V3.10.1 clauses 29.4.3.8
and 29.4.3.9; at most 200 messages, none older than 30 minutes). Such an SDS
goes out like any other (`CALL_STATE_SHORT_TRANSFER`, then the SDS frame), so
every server takes it.

**Only to a server that offers `sds-time`**, the Basestation sends right
after the SDS frame:

| | |
|---|---|
| Message type | `SERVICE_SDS_TIME` = `0x2B`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"uuid":"<session of the SDS>","received_ms":1796565698000}` |
| `received_ms` | Unix time in milliseconds at which the Basestation received the SDS from the radio |

The server keeps the time with the SDS and shows it in the SDS log (marked
"late") next to the time the SDS reached it. It takes the message only from
a Basestation login, for an SDS that reached it within the last minute, and
only a time before the arrival and at most a day back; the first time named
for an SDS stays. Routing and delivery of the SDS do not change, and nothing
is added to the SDS itself. Unknown fields are ignored.

## 12k. Emergency ended at the radio (`emergency-end`)

No ETSI message tells the network that a radio left its emergency mode. What
the network does see is the end of the emergency call: when the user ends the
emergency during that call, the radio, as the call owner, releases it with
U-DISCONNECT, disconnect cause "user requested disconnection" (ETSI
TS 100 392-2 V3.10.1 clause 14.5.2.3.1; seen on a Motorola MTP6650). Taking
this as "emergency over" is a choice of this extension, not a rule of the
standard.

**Only to a server that offers `emergency-end`**, a Basestation sends, when
the owner of a group call with call priority 15 (clause 14.8.12) releases it
that way:

| | |
|---|---|
| Message type | `SERVICE_EMERGENCY_END` = `0x2C`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"issi":2320972}` |
| `issi` | The radio whose user ended the emergency |

The call itself ends as always (`CALL_GROUP_IDLE`), so a server without the
extension misses nothing it had before. This server takes the message only
from a Basestation login and only for an ISSI registered over that
connection, and then drops the held emergency of that radio (12.4) at once.
A new emergency status or emergency call of the radio is a new emergency.
Unknown fields are ignored.

## 12l. Pre-coded status (`status-msg`)

A radio sends a pre-coded status as U-STATUS and receives one as D-STATUS
(ETSI TS 100 392-2 V3.10.1 clauses 14.7.2.7 and 14.7.1.11; the values are
in clause 14.8.34, table 14.72). Brew carries it as an SDS of 16 bits, which cannot be told
from 16 bits of user defined data, so the receiving Basestation sent it to
the radio as D-SDS-DATA. With `status-msg` the status is named:

| | |
|---|---|
| Message type | `SERVICE_STATUS_MSG` = `0x2D`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"uuid":"…","status":33281,"acked":false}` |
| `uuid` | The uuid of the `SHORT_TRANSFER` / `SDS_TRANSFER` pair that follows |
| `status` | The pre-coded status, the same 16 bits the SDS carries |
| `acked` | `true`: the sender already had the network's answer (below); nobody answers again |

It is sent **right before** the `SHORT_TRANSFER` of the same uuid, by a
Basestation only to a server that offers `status-msg`, and by the server only
to a Basestation that names `status-msg` in its `SERVICE_BTS_INFO`
capabilities. The SDS itself is unchanged, so everything without the
extension sees what it saw before. A Basestation that gets the message sends
the SDS as D-STATUS, to a radio or to the members of a group. The server
takes it only from a Basestation login, drops one whose SDS does not follow
within 30 s or whose 16 bits differ, and does not keep a named status in the
SMS Center (a status says what is true now). Unknown fields are ignored.

**The answer.** ETSI has no acknowledgement for a status. The TETRA
Interoperability Profile (TCCA TTR 001-01 V7.0.0 clause 11.2, table 11)
reserves status values for it, sent as an ordinary status from the called
address back to the sender; clause 11.3 leaves it to the network, except
for the emergency request, which is answered. Of these, two are used:

| Value | Meaning | When |
|---|---|---|
| `0xFE00` | General status acknowledgement | the called radio acknowledged the D-STATUS on layer 2; at once for a group and for the emergency request |
| `0xFE05` | Destination not reachable | no route, or the radio did not acknowledge |

Both sides answer only with their switch on (`[status] ack`, on by
default, off in the first releases; a radio that does not know the values
may show them as an incoming status, then switch it off). For a status to a radio the Basestation that delivers it answers,
after the layer 2 result; for a group and for the emergency request the
Basestation of the sender answers and sets `acked`. The server answers for
its own addresses (`[status] sender_issi`, `dispatch_issis`), and with
`0xFE05` when it can hand the status to nobody. Values `0xFE00` to `0xFE1F`
and SDS-TL short reports (`0x7C00` to `0x7FFF`) are never answered.
A status never crosses a Multi Network link (12b, docs/Multi-Network.md).

**Apps (Terminal logins).** The server offers `status-msg` on the 101 of a
Terminal upgrade too. An app has no `SERVICE_BTS_INFO`; it accepts the offer
by sending `SERVICE_STATUS_MSG` with an empty object (`{}`) once after its
login, like `emergency-clear` (12.4). From then on it gets the message in
front of every status sent to its ISSI or to a group it is in, and it names
a status it sends the same way (message, then `SHORT_TRANSFER`, then the
16 bit `SDS_TRANSFER`), so the radio's Basestation sends D-STATUS. Answers
(`0xFE00`, `0xFE05`) reach it as a status from the called address. Nobody
answers a radio for the app: an app that wants to acknowledge sends status
`0xFE00` back itself (the called party may, TTR 001-01 clause 11.2). An
app that did not accept gets and sends the plain 16 bits, as before, and a
`SERVICE_STATUS_MSG` from it is ignored.

**The list for apps.** An app that accepted gets the network's status list,
right after its accept and again whenever the list or the addresses change:

| | |
|---|---|
| Message type | `SERVICE_STATUS_LIST` = `0x2E`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"list":[{"value":32769,"name":"Available","color":"green"}],"dispatch":[9001,9000]}` |
| `list` | Every named status: `value` (`0x8000` to `0xEFFF`), `name` (up to 40 characters), `color` (`none`, `green`, `blue`, `yellow`, `red`) |
| `dispatch` | The addresses the server takes a status for (`dispatch_issis`, then `sender_issi`); may be empty |

Each message replaces the list the app had. Sending the accept (`{}`) again
brings the list again. Basestations and apps that did not accept never get
it. Unknown fields are ignored.

The server's status list (`[[status.list]]`, Status page) names the
user values `0x8000` to `0xEFFF` (table 11) for the dashboard and the apps;
it is not part of the protocol.

**A status from the server (dispatch assigns a status).** A status sent
from the dashboard goes out from `sender_issi` like any other status
(marker, header, 16 bits). It is a message to the radio. Once the radio's
side answers `0xFE00` to `sender_issi`, the server takes that status as the
radio's own from then on (last status, map, history, marked *assigned*): a
Basestation answers when the radio acknowledged the D-STATUS on layer 2 and
its `[status] ack` is on, an app answers itself. No answer or an error code
changes nothing. An app that takes over such a status as its own shows it
and answers `0xFE00`; it does not need to send the status again.

For such a status with a user value (`0x8000` to `0xEFFF`) the marker
carries one more field, `"assign": true`:
`{"uuid":"…","status":33281,"acked":false,"assign":true}`. It says that
dispatch means the status as the new status of who gets it. Only the
server's own sender sets it; the field of a Basestation or an app is dropped
on the way. Without the field it is `false`. A Basestation ignores it.

**To a group.** Nobody answers a status to a group (TTR 001-01 clause 11.3),
so the server does not wait: for every app (Terminal login that accepted
`status-msg`) with a radio on that group it notes the status as that radio's
own at once (last status, map, history, marked *assigned*). The app takes it
over when the marker says `"assign": true` and sends no `0xFE00`. An app
gets the marker for every group it is affiliated to; the server does not
know which one is selected. Radios at a Basestation keep their own status,
and so does an app that did not accept the extension. A status to a group
from anybody else (a radio, an app, also under a dispatch address) is shown
and changes nobody's status.

## 12m. Planned update or restart of the server (`server-notice`)

When the server is updated or restarted with `update.sh` (by hand or from the
dashboard, see [Software-Update.md](Software-Update.md)), the Basestations
lose their connection for a moment. With this extension the server tells them
beforehand, so a station can report "server update running" instead of an
outage (FlowStation: one Telegram message that is edited when the server is
back, and a tile in the dashboard menu).

**Only to a Basestation that named `server-notice` in the `capabilities` of
its `SERVICE_BTS_INFO`**, the server sends:

| | |
|---|---|
| Message type | `SERVICE_SERVER_NOTICE` = `0x30`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"seq":1797179087030,"started_ms":1797178952580,"kind":"update","phase":"restarting","from":"2.0.4","to":"2.0.5"}` |
| `started_ms` | Unix time in milliseconds at which the run started; the same in every message of one run |
| `seq` | rises with every step of a run; a message that is not newer than the last one is ignored |
| `kind` | `update` or `restart` |
| `phase` | `building`: the new version is being built, the server still runs. `restarting`: the server stops now. `done`: it is back. `failed`: the run stopped before the restart, the server kept running. `rolled_back`: the new version did not start, the old one runs again |
| `from`, `to` | version before and after (may be empty; `restart` names none) |

A run starts with `building` (update) or `restarting` (restart). `restarting`
is sent about two seconds before the server stops. After the restart the
server has no connections, so a Basestation that announces itself
(`SERVICE_BTS_INFO`) within 15 minutes of the last step is sent that step
again; this is how `done` and `rolled_back` reach it. A station that sees its
connection return before `done` arrives can take the return itself as the end
of the interruption.

The message is information only: nothing in routing, registration or calls
depends on it, and a Basestation that does not know it loses nothing. Unknown
fields are ignored. A server that is stopped in another way (`docker restart`,
`systemctl restart`, a crash) sends nothing.

## 12n. Telemetry and control addresses at the Brew login (`link-announce`)

A Basestation needs three connections to a server: Brew, telemetry and
control. With this extension it only needs the Brew server entered: the
answer to its Brew login says where the other two listeners are. No address
is built into the station.

The server offers `link-announce` in `X-Brew-Extensions` of the `101` answer
to a Basestation login. In the same answer it sends, per link, at most one
header:

| Header | Value | Meaning |
|---|---|---|
| `X-Brew-Telemetry`, `X-Brew-Control` | `wss://<host>:<port>/` | the listener for this login; always `wss` |
| | `denied` | this login is not released for that link |
| | (no header) | the server does not announce the link: its listener is off, or the admin left the announcement off |

The address is the one the admin entered for stations to reach the listener
from outside (`[link_announce]`, Server settings, *Automatic station
set-up*); `listen` is only the bind address. The announcement is off until
the admin switches it on.

**Released.** A login gets the address when the listener is on, its
announcement is on, and the login's name is in that listener's login list
with the same password as in the Brew list, or the listener asks for no
login. A name that is in the list with another password is not released (the
listener would refuse the Brew password). A Brew login without a name
(server without `[auth]`) is released only for a listener that asks for no
login. Nothing else changes on the server: the three login lists stay
separate, each listener checks its own list (HTTP Basic) and refuses a wrong
login with `401`.

**Basestation.** A link set to automatic:

- follows an announcement only when it came on the login of its current
  primary Brew server (same host, port and username), that connection uses
  TLS and has a username and a password;
- takes only `wss://host[:port]/` (no user info, path `/`, no query);
  anything else counts as no announcement;
- connects there with HTTP Basic, username and password of its Brew login;
- `denied`: does not connect and does not try again until its next Brew
  login. A `401` from the announced address is treated the same way;
- no announcement (a server without the extension, or the announcement is
  off): does not connect and asks for the address to be entered by hand;
- every Brew login replaces the announcement. While the Brew connection is
  down, the links to the last announced addresses stay up.

A link set to manual ignores the announcement. So a release changed on the
server reaches a station at its next Brew login.

**Backward compatibility.** A Basestation that does not know the extension
ignores its name and the two headers. Towards a server without it (TetraPack,
Brandmeister, an older brew-server) nothing is announced and the station's
links work as entered by hand. Terminals are not sent the headers.

## 12o. Group call released by its owner (`group-release`)

`CALL_GROUP_IDLE` ends one over. It does not say that the call is over: after
it, every Basestation keeps the call for its own hang time. The radio that set
a group call up is its owner (ETSI TS 100 392-2 V3.10.1 clause 14.5.2.7) and
stays it when others talk. When its user ends the call the radio sends
U-DISCONNECT (clause 14.5.2.3.1), and the network should tell the other radios
with D-RELEASE (clause 14.5.2.3.3). This message carries that to the other
Basestations.

| | |
|---|---|
| Message type | `SERVICE_GROUP_RELEASE` = `0x31`, class `CLASS_SERVICE` (`0xF4`), NUL-terminated JSON |
| JSON | `{"uuid":"<session of the last over>","issi":2320972}` |
| `uuid` | Session UUID of the last over of the call, as in its `CALL_GROUP_TX` |
| `issi` | The radio whose user ended the call |

**Basestation → server**, only to a server that offers `group-release`, when
the owner releases the call and nobody else holds the floor. If the owner was
talking, `CALL_GROUP_IDLE` goes first. If somebody on another Basestation is
talking, only the owner leaves, the call goes on and nothing is sent.

**Server → Basestation**: this server passes the message to the other
Basestations that took part in that over and named `group-release` in the
`capabilities` of `SERVICE_BTS_INFO`. It takes it only from a Basestation of
that over, and drops it when the group is in use again or a later over has
ended since. For linked talkgroups and pools each
Basestation gets the UUID it knows from its own `CALL_GROUP_TX`.

**The receiving Basestation** plays voice it still holds, then sends
D-RELEASE with disconnect cause "user requested disconnection". It ignores a
UUID that is not the last over it had on the group, and a group on which
somebody is talking.

**Limits.** Terminal logins and linked networks are not told; for them the
over ends with `CALL_GROUP_IDLE` as before. A radio that moved to another
Basestation during the call is not known as its owner there.

**Backward compatibility.** Without the extension on the server or on a
Basestation, that Basestation ends the call after its hang time, as before.
Unknown fields are ignored.

## 12c. Fleet Control (`fleet-control`)

Not a Brew message type. A server that offers `fleet-control` lets
Basestations be managed over the Basestation control channel (WebSocket,
subprotocol `bluestation-control-v1`): `StationHello`, `CommandResult` and
the Fleet Control commands. The offer on the Brew connection only tells the
Basestation to show its local switch; the station acts on the offer in the
control channel's 101. Full protocol: `docs/Fleet-Control.md`.

## 12d. Group SDS between Basestations (`group-sds`)

No message of its own. An SDS travels as in the base protocol:
`CALL_STATE_SHORT_TRANSFER` (source, destination) followed by
`FRAME_TYPE_SDS_TRANSFER` with the same session UUID, answered with
`FRAME_TYPE_SDS_REPORT`.

Without the extension a Basestation sends the server an SDS addressed to a
talkgroup only when it has no radio of that group itself, so the group's
radios on other Basestations never get it.

A server that offers `group-sds` states that it passes an SDS for a GSSI to
every other Basestation with radios affiliated to that GSSI (never back to
the sender). Towards such a server a Basestation:

- also sends the server, once, a group SDS that it delivered to its own
  radios (subject to its own switches: SDS over Brew on, the GSSI routed to
  Brew, not a local-only range);
- must not send the server an SDS that came from the server.

Independently of the offer a Basestation should accept an SDS for a GSSI
from the server when it has radios of that group, send it on air addressed
to the GSSI (D-SDS-DATA, TS 100 392-2 clause 14.7.1.10) and answer with
`SDS_REPORT` status 0; with no radio of the group it drops it without a
report. The server gets one report per Basestation and keeps the session
until its timeout.

A Basestation that follows this names `group-sds` in the `capabilities` of
its `SERVICE_BTS_INFO` (section 3.2). The server does not depend on it; it
only shows it (dashboard, capabilities of a station), so an operator sees
which stations take group SDS. A Basestation that does not know the
extension behaves as before: it keeps group SDS local and drops one from
the server.

## 13. Implementation checklist

Server:

- [ ] Offer `X-Brew-Extensions` on the 101 for Basestation-mode connections.
- [ ] Parse `SERVICE_BTS_INFO`; keep the cell registry and each connection's
      capabilities; drop both on disconnect.
- [ ] Late entry on register / reregister / affiliate (section 9).
- [ ] Relay 0x15 / 0x16 / 0x17 with own transaction ids, timeout, `gone` on
      disconnect, the status 2 reasons, only between `handover-v1`
      Basestations.
- [ ] On a registration through another Basestation: move individual calls,
      `SERVICE_MS_MOVED`, end the moved talker's overs (section 7), unless the
      handover was prepared.
- [ ] Answer `SERVICE_CALL_RESTORE`; restore window; `SERVICE_CALL_NOT_RESTORED`.
- [ ] Optional: `call-handoff`: ask the peer's Basestation for a local call
      (1.5 s), record its answer as a private call; leave the join to the
      peer's Basestation (section 8.5).
- [ ] Optional: `SERVICE_MS_CELL`, `SERVICE_MS_RESELECTION` for display.
- [ ] Optional: keep the optional cell fields of `SERVICE_BTS_INFO` (5.1.1)
      and send `SERVICE_CELL_DIRECTORY` (5.3) to capable Basestations.
- [ ] Optional: send `SERVICE_GROUP_ACCESS` (12.2) to capable Basestations.
- [ ] Optional: answer `SERVICE_ISSI_CHECK` (12a.1).
- [ ] Optional: `mni` (12b): visitor table, home registration, group calls
      both ways with `SERVICE_CALL_NETWORK`, individual calls and SDS by
      `calling` / `called`.
- [ ] Optional: `emergency-clear` (12.4): offer it to Terminal logins, keep
      who accepted, send `SERVICE_EMERGENCY_CLEAR` only to those, end the
      ISSI's emergency calls with cause 14.
- [ ] Optional: `group-release` (12o): keep the last over of each group with
      its Basestations, pass `SERVICE_GROUP_RELEASE` to the capable ones.

Terminal app:

- [ ] Optional: `emergency-clear` (12.4): accept with `{}` after
      `SUB_REGISTER` when offered; on a message for the own ISSI switch SOS
      off, release PTT, show it, answer with `{"issi":N,"cleared":bool}`.

Basestation:

- [ ] Read `X-Brew-Extensions`; send each message only when offered; announce
      capabilities only when offered.
- [ ] Send `SERVICE_BTS_INFO` after every connect and on config change.
- [ ] Serving side: U-PREPARE to a foreign neighbour → request, hold
      D-NEW-CELL until the result or the 3 s fallback; no `SUB_DEREGISTER`
      after success.
- [ ] Target side: forward registration into MM, answer with MM's PDU; grant
      the moved talker; restore group calls held only as network calls.
- [ ] On `SERVICE_MS_MOVED`: end the radio's over, drop it silently.
- [ ] `call-restore`: release on cause 14 without a release back; ask for an
      unknown individual call on U-CALL RESTORE; report "roaming" updates.
- [ ] Optional: `call-handoff`: answer `SERVICE_CALL_HANDOFF` with the local
      call bridged under a new UUID; hold a duplex call whose leg went silent;
      join a network call of two own radios on U-CALL RESTORE.
- [ ] Optional: report what each cell broadcasts in `SERVICE_BTS_INFO`
      (5.1.1); take `SERVICE_CELL_DIRECTORY` to name and check neighbours.
- [ ] Optional: take `SERVICE_GROUP_ACCESS` and refuse attachments, set-ups
      and requests to talk (section 12).
- [ ] Optional: `group-release` (12o): report the owner's release, release the
      call of the named over when it arrives.

## 14. Reference implementation

- brew-server: `src/carriers.rs` (registry, `SERVICE_BTS_INFO`,
  `SERVICE_MS_CELL`, `SERVICE_CELL_DIRECTORY`), `src/handover.rs` (relay, `SERVICE_MS_MOVED`),
  `src/roaming_log.rs` (`SERVICE_MS_RESELECTION`), `src/call_restore.rs`,
  `src/group_access.rs` (`SERVICE_GROUP_ACCESS`),
  `src/group_release.rs` (`SERVICE_GROUP_RELEASE`),
  `src/router.rs` (registration handling and late entry).
- FlowStation: `crates/tetra-entities/src/net_brew/protocol.rs` (messages),
  `net_brew/worker.rs` (negotiation, cell directory, group access), `mm/mm_bs.rs` and
  `cmce/subentities/cc_bs/procedures/` (group access on the air), `net_dashboard/roaming.rs` (Roaming page), `mle/mle_bs.rs` (U-PREPARE,
  D-NEW-CELL, D-PREPARE-FAIL), the Brew entity and CMCE for restores.

## 13. Stun and unstun (`ms-disable`)

Offered in `X-Brew-Extensions` to Basestations; a station that takes it names
`ms-disable` in the `capabilities` of `SERVICE_BTS_INFO`.

`SERVICE_MS_DISABLE` (0x2F), JSON with a trailing NUL:

| Direction | Body | Meaning |
|---|---|---|
| server → station | `{"issi":2320001,"disable":true}` | disable temporarily (`false`: enable) |
| station → server | `{"issi":2320001,"disabled":true,"result":0}` | the radio's U-DISABLE STATUS |

`result` is the Enable/Disable result of TS 100 392-7 table A.53 (0 =
successful). The server sends the command to every capable station when it is
given, the whole list after `SERVICE_BTS_INFO`, and it again when a listed
radio registers. A station marks the radio in every cell and sends D-DISABLE /
D-ENABLE only where the radio is registered.
