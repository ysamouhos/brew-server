# Blocked apps

Keep an app off this server, by the name it sends in its `User-Agent`. Manage
it under **System -> Server settings -> Blocked apps** on the dashboard (admins
only) or in `brew-server.toml`:

```toml
[blocked_apps]
user_agents = ["TetraTerminal"]
honeypot = true
```

## What counts as the app

The name is the part of the `User-Agent` before the first `/`. The entry
`TetraTerminal` blocks `TetraTerminal/1.4.2`, `TetraTerminal/2.0.1 (iOS 18)`
and every other version of it. Upper and lower case do not matter. A whole
`User-Agent` can be pasted into the field: everything from the `/` on is
dropped. `TetraTerminalPro/1.0` is a different app and is not blocked.

The dashboard lists the apps connected right now under **Connected now**, with
their versions and whether they are stations, terminals or server links, each
with a **Block** button. A client that sends no `User-Agent` cannot be blocked
here.

## What happens

- **At once.** A connection of the app that is open when it is blocked is
  dropped. Blocking an app that stations use asks first, since those stations
  lose the server until it is unblocked.
- **Honeypot on (default).** When the app comes back, discovery and the
  WebSocket upgrade answer as they do for any client. With `[auth]` on it is
  asked for its login (`401`) as usual, so the login it uses is known, but it
  is let in whatever it answers, also with a wrong password or an unknown
  login. The connection leads nowhere: nothing it sends reaches
  the network, nothing is sent to it, and it is not listed as a station or
  terminal. The app sees no error it could retry on. The card lists the
  connections held there (at most 100 at a time; one more gets `403`), and the
  server answers their pings and closes them once they go silent, as any link.
- **Honeypot off.** The app gets `403 Forbidden` on its discovery GET and on
  its upgrade, and usually keeps trying.
- **Unblock.** The app may connect again at once. Its connections in the
  honeypot are closed, so it comes back in properly with its next try.
  Switching the honeypot off closes them too (they then get `403`).

## Who tried

Every attempt is listed under **Recent attempts** (the last 200 are kept in
memory, the card shows 30) with its time, app and full User-Agent, address,
result (honeypot, `403` or dropped when it was blocked) and:

- **Login:** the Brew username it sent (Digest, `[auth]` on), checked against
  `[auth.users]`: *password correct*, *wrong password* or *unknown login*. The
  password itself is never stored or shown.
- **ISSI:** the ISSIs it registered or affiliated, with their name from the
  Directory or the call sign database. A connection in the honeypot is
  watched for that, so the ISSIs show up there too; for an open connection
  that is dropped when its app is blocked, the ISSIs registered on it are
  taken. A `403` never gets this far, so it has no ISSI.

Each blocked app shows the logins and ISSIs seen with it, and the honeypot
list shows both for every held connection.

Attempts are counted per app since the server started, with the time of the
last one, and logged at most once a minute per app (`Brew connection of a
blocked app sent to the honeypot` / `Brew connection refused: app blocked on
Server settings`). Every change is logged with the admin who made it (`blocked
apps changed`).

Changes on Server settings apply **immediately and without a restart**; the
config file is updated at the same time. Editing the file by hand, or saving
the raw config, restarts the server as any other config change does.

## What it does not cover

Only Brew connections (apps, stations, bridges, linked servers) are checked.
The telemetry and control channels of stations are not affected, and neither
are this server's own links to other networks (Multi Network), which it dials
itself.
