# OIDC (1.0)

> Part of the [Kura spec](../spec.md). Related: [accounts](accounts.md), [security](security.md), [api](api.md#session-and-server), [configuration](configuration.md#kuratoml), [frontend-screens](frontend-screens.md).

Signing in through an external identity provider, 1.0: identities, providers, the flow cookie, signing in, linking and unlinking. Passwords, sessions and re-authentication are in [accounts](accounts.md); the routes are in the [API](api.md#session-and-server).

## Identities

- **Identities**: an extra way to sign in, never a replacement for the password: every account has a local password, so there is one kind of account and re-authentication always uses that password. An external login is bound to the pair `issuer + sub` (the provider and its fixed id for that person), stored in its own table pointing to the user. Never to `email` or `preferred_username`: many providers let people choose or change them, sometimes unverified, so matching by them would let anyone who registers `maria@example.com` at the provider into Maria's account. They are only displayed.
  - OIDC never creates users: an identity is only accepted once it is linked to an account the owner created, and an unlinked identity is refused. So the provider never decides who gets into the instance, and no name or attribute from it is ever used to build an account.

## Providers

- **Providers are configured in `kura.toml`** (`[[oidc]]`, [configuration](configuration.md#kuratoml)), not in the panel: they are infrastructure (a client secret, a redirect URI derived from `public_url`), change rarely, and whoever runs the server is the owner (the setup code comes from the server log). So there is no configuration screen or API to protect.
  - Each entry: `id`, `name` (the button label), `issuer`, `client_id`, `client_secret_file` (a file, like worker tokens). Several providers are allowed. `api` refuses to start on a duplicate `id` or `issuer`, an `id` outside `[a-z0-9_-]{1,32}` (it goes into routes and the redirect URI), an issuer that is not `https://` (an `http://` one only when `public_url` is `http://localhost`, for development) or an unreadable secret file. With any other `http://` `public_url` ([Profile C](deployment.md)) it refuses to start with providers at all: the code and the session would travel in clear, and most providers refuse an `http://` redirect URI.
  - The redirect URI to register at the provider is `<public_url>/api/v1/auth/oidc/<id>/callback`, one per provider; the docs give examples for Authelia, Authentik, Keycloak and Pocket ID.
  - `api` fetches the discovery document and the JWKS when first needed, not at startup, so it starts while the provider is down. Both are cached in memory; the JWKS is fetched again when a token names an unknown `kid`, and after a failure `api` tries again at most once a minute, so unauthenticated requests cannot make it hammer a dead provider. The endpoints the discovery document gives must be `https://` (unless `public_url` is `http://localhost`), so the client secret never travels in clear text. Requested scopes: `openid email profile`, the last two only for display.
  - Calls to providers are bounded in `api` itself, since `/start` hands anyone a valid flow cookie and the callback then exchanges whatever code it gets: every call (discovery, JWKS, code exchange) has a 10 s timeout and goes through a semaphore of 4 at once. Only code exchanges count against a per-IP limit: a callback that passed the flow cookie checks (MAC, expiry, provider, `state`), 20 per IP in 15 minutes, with the `/56` and `/48` aggregates and the bounded table of [failed sign-ins](accounts.md#failed-sign-ins). So another site cannot spend a visitor's budget, since its requests carry no `Lax` flow cookie, and `/start` calls no provider. Each flow cookie allows one exchange: `api` keeps the `nonce`s of used cookies in memory until they expire, in a bounded set, so a replayed cookie is refused before any call. Past a limit the callback fails like any other (`/account?error=oidc_failed` for a link or with a valid session, otherwise `/login?error=oidc_failed`), so a script cannot pile up outbound requests or get Kura's client throttled by the provider.
  - Removing a provider leaves its identities unusable, shown as "provider no longer configured" with Unlink. Changing a provider's `issuer` breaks its links, since they are bound to it.

## Data

- **Data**: `oidc_identities (id, user_id, provider_id, issuer, subject, label, linked_at)`, unique on `(issuer, subject)` (an identity belongs to one user) and on `(user_id, issuer)` (one link per provider and user). `label` is the provider's `email`, else `preferred_username`, else `sub`, refreshed at each login and only displayed. It is sanitized like file names (NFC; control and bidirectional override characters replaced with `_`; cut to 255 characters), never refused, so a provider's value can neither break a login nor the page. Identities are credentials, so the deletion backup leaves them out ([deletion](deletion.md)).

## Signing in

- **Flow cookie**: starting a login or a link sets `__Host-kura_oidc` (`kura_oidc` when `public_url` is `http://`, as for the session cookie, [security](security.md)): `HttpOnly`, `SameSite=Lax`, `Path=/`, 10 minutes. It holds the `state`, PKCE verifier, `nonce`, provider id, purpose (`login` or `link`), the validated `next` or, for a link, the session it belongs to, and an expiry, all authenticated with a keyed BLAKE3 MAC under a random key generated when `api` starts. Without the MAC, someone with a stolen session could forge a link cookie for it and bind their own identity without the password; a restart only means an in-flight sign-in starts over. The callback checks the MAC and the expiry before any call to the provider, and clears the cookie on every outcome. `/start` and `/callback` answer with `Cache-Control: no-store`.
- **Signing in**: the login page lists `GET /api/v1/auth/providers` and each button links to `/api/v1/auth/oidc/<id>/start?next=…` (`next` checked with the same same-origin rule as the login page, [frontend-screens](frontend-screens.md)). The callback requires a valid flow cookie for that provider (`cookie.provider == <id>`) whose `state` matches, exchanges the code, and validates the ID token with a maintained OIDC library: `iss` equal to that provider's `issuer` (with the per-provider redirect URIs, this stops mix-up attacks between providers), `aud`, `azp`, expiry, `nonce` and the signature, with the asymmetric algorithms the provider's discovery document advertises (RS*, PS*, ES*, EdDSA); `none` and HS* are refused.
  - An identity linked to an `active` user gets a session exactly like the password login: the same token and sliding expiry (`session_lifetime_days`, [configuration](configuration.md#limits)), named from the `User-Agent` plus "via <provider name>" (cut to the token name limit), restricted while a [forced password change](accounts.md#passwords-and-user-names) is pending. Then it goes to `next` or `/`.
  - Unlinked, or linked to a disabled or deleting user: `/login?error=oidc_no_account`. A provider error (the user cancelled), a failed exchange or validation, or a missing or expired cookie: `/login?error=oidc_failed` (`/account?error=oidc_failed` when the browser still has a valid session, [API](api.md#session-and-server)), with the reason in the log.
  - The session is Kura's own: logging out of Kura does not log out of the provider, and disabling someone at the provider does not end their Kura sessions (no back-channel logout). The owner disables the user in Kura for that.

Signing in with a provider:

```mermaid
sequenceDiagram
    autonumber
    participant B as Browser
    participant A as api
    participant P as Provider
    B->>A: GET /api/v1/auth/oidc/{id}/start?next=...
    A-->>B: 302 to the provider, sets __Host-kura_oidc (state, PKCE verifier, nonce, expiry, MAC)
    B->>P: authorization request with state, PKCE challenge and nonce
    P-->>B: 302 to /api/v1/auth/oidc/{id}/callback?code&state
    B->>A: callback with the flow cookie
    A->>A: check MAC, expiry, provider and state
    A->>P: exchange the code with the PKCE verifier and client secret
    P-->>A: ID token
    A->>A: validate iss, aud, azp, exp, nonce and signature, look up issuer + sub
    A-->>B: session cookie, flow cookie cleared, 302 to next or /login?error=...
```

## Linking and unlinking

- **Linking** (own account only): from the account page, `POST /api/v1/me/oidc/<provider>/link` with the current password ([re-authenticated](accounts.md#roles-and-re-authentication)), only from a browser session, never an API key, which could not finish the callback. It answers the provider URL and sets the flow cookie bound to that session; the callback accepts the link only in that same session, so an attacker cannot start a link with their own provider account and get a victim's browser to finish it. The owner does not link identities to other users: it cannot complete the provider's login as someone else, so each user links their own after signing in with the password the owner gave them.
- **Unlinking**: a user removes their own links without a password, since it only removes access. The owner removes another user's links (a compromised provider account), re-authenticated. Sessions already created through OIDC keep working until they end or are revoked, like any session.
