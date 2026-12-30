# Reverse proxies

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
