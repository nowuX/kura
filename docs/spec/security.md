# Security baseline (MVP)

> Part of the [Kura spec](../spec.md). Related: [deployment](deployment.md), [data-model](data-model.md).

**Both profiles**
- `kura.toml` sets `public_url` (`https://photos.example.com`). `api` derives the cookie settings and the allowed `Origin` from it.
- Session cookie: `HttpOnly` (scripts cannot read it), `Secure` (HTTPS only), `SameSite=Lax` (not sent on cross-site POSTs). Passwords hashed with argon2id, 15 to 128 characters ([data model](data-model.md)).
- `Secure` cookies are not sent over plain HTTP. If `public_url` is `http://` (development, such as `http://<tailscale-ip>:<port>` without a proxy), cookies drop `Secure` and `api` logs a warning on every start.
- CSRF: on top of `SameSite`, `api` rejects cookie-authenticated state-changing requests whose `Origin` header does not match `public_url`.
- Media is always authorized by `api`: URLs are not secrets. Responses carry `Cache-Control: private, immutable`, so browsers cache them and shared caches do not.
- Security headers on every response: strict `Content-Security-Policy` (no external origins; `img-src 'self' data: blob:`, since ThumbHash placeholders are drawn as `data:`/`blob:` images), `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` (media URLs never leak to other sites), `frame-ancestors 'none'`.
- Login rate limiting at the proxy (included in every proxy example, [deployment](deployment.md)) until `api` has its own limiter (planned hardening).
- Only `api`'s public HTTP port is published. The worker API listens on a separate port on the internal Docker network, is never routed by the proxy, and requires the worker token. A worker can only submit results for jobs leased to it.
- `api` trusts `X-Forwarded-For` / `X-Forwarded-Proto` only from the proxy addresses listed in `kura.toml` (`trusted_proxies`): the address of whatever connects to `api`. In profile B that is the VPS proxy's Tailscale IP, or the homelab proxy if there is one, plus `edge` if it is used ([edge](edge.md)).

**Profile B: frontend on a VPS, backend at home over Tailscale**
- The VPS is the only public machine.
- The homelab has no open ports. `api` (or the homelab proxy) listens only on the homelab's Tailscale IP. The worker API and the workers are not reachable from the tailnet.
- A Tailscale ACL lets the VPS reach only that one port on the homelab (`tag:kura-frontend → tag:kura-backend:<port>`), so a compromised VPS cannot reach SSH or other services.
- Inside the tunnel, plain HTTP is fine: WireGuard already encrypts it.
- Trust: the VPS terminates TLS, so it sees requests, session cookies and media in transit. Keeping it out of the clear-text path needs TLS passthrough to the homelab (planned, [roadmap](roadmap.md)).
