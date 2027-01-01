# Reverse proxies

## In the dashboard

**Server settings → Reverse proxy** (admins). If a proxy on the own host or
network already sends `X-Real-IP`, its address is proposed there: check that it
is your proxy and choose **Trust this proxy**. Otherwise type the address and
choose **Add**. It applies to new connections at once, without a restart; open
connections show the new address when they connect again. The card also says
whether the proxy really sends the header. The switch in the title bar turns it
off and on; the list is kept (`enabled = false` in the config file). Addresses
from the internet are never proposed.

Admins see the client addresses. For another user tick *IP addresses of
stations and apps* under **Dashboard users**, see
[Dashboard-Users.md](Dashboard-Users.md).

## In the config file

The server does not trust forwarded client addresses by default. To use
`X-Real-IP`, explicitly list the exact IP addresses from which the proxy
connects in `[proxy].trusted_ips`:

```toml
[proxy]
trusted_ips = ["127.0.0.1", "::1"]
```

Only a connection whose socket peer matches one of these addresses may supply
`X-Real-IP`. The proxy must overwrite that header with the client address it
observed; do not pass through a client-provided value. For example, nginx can
set:

```nginx
proxy_set_header X-Real-IP $remote_addr;
```

The setting applies to Brew, telemetry, and control WebSocket listeners.
`X-Forwarded-For` is not used. Values must be a single bare IPv4 or IPv6
address; ports and lists are rejected. If the peer is not trusted or the
header is absent or invalid, the socket peer address is used.

For Brew connections, the server keeps the actual socket peer address
separate from the proxy-reported client IP. The dashboard shows the client IP
for proxied connections (without inventing a client port).

List only proxy addresses that are controlled and configured to overwrite the
header. Exact IPs are required; CIDR ranges are not supported. If the proxy's
address changes, update the list accordingly. When no proxy is configured,
leave this section out: forwarded headers are then ignored.
