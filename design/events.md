# Events (SSE)

> Part of the [Kura spec](README.md). Related: [api](api.md), [frontend](frontend.md), [sharing](sharing.md), [notifications](notifications.md).

Server-sent events that tell open web clients what to refetch: the stream, who receives what, the events, and how the web handles the connection.

## Stream

- `GET /api/v1/events`, authenticated by the session cookie (`EventSource` cannot send headers; same origin, so the cookie goes along).
- A user only receives events about assets they can see, checked when each event is sent, not when the stream opens, so unsharing an album (1.0) stops its events at once. Events that take access away (unsharing, leaving, trashing or purging an asset) also go to whoever could see the asset or album just before the change, so their screens drop it ([sharing](sharing.md#shared-albums-10)).
- **Streams follow revocation**: revoking the stream's session (logout, ending other sessions), disabling or deleting its user closes the stream at once, even if whoever asked hangs up before the answer: requests that change passwords, sessions, API keys or users, and those of the jobs panel, always run to their end. As a second barrier, `api` revalidates the stream's session with every `:keepalive` and closes it if the session is no longer valid. The first `:keepalive` is sent as the stream opens.
- **No replay**: after a reconnect the web invalidates every query instead of asking for missed events, so `api` keeps no event buffer beyond what a stream has yet to send; a stream more than 10,000 changes behind is closed, which makes its client reconnect.
- Each stream sends its events in batches, at most one per second, the first at once, so 10,000 CLI uploads do not cause 10,000 refetches. A batch is one message per event type, whose data is `{ "assets": [{ "id", … }] }` for the asset events.
- At most `sse_streams_per_user` streams per user (20 by default, [configuration](configuration.md#limits)); opening another closes that user's oldest one, so no user can exhaust `api`'s connections.
- `api` sends a `:keepalive` comment every ~30 s, since proxies close idle connections, and `X-Accel-Buffering: no`, since nginx would otherwise buffer the stream.

## Events

- **Events are hints, not data**; the web refetches and never builds state from the payload:
  - `asset.created`, `asset.updated` (ready, failed, new `v`, flags and, from 1.0, edits such as date or description) and `asset.removed` (trashed, purged), each with the asset id and every bucket month it belongs to: `capture_month`, `upload_month` (from `uploaded_at`) and, when trashed or just restored from the trash, `trashed_month`. When an edit changes the capture date (1.0), the event also carries the previous `capture_month`, so both months are refetched. Editing an asset does not change its albums' last change. Each view refetches the pages it has loaded of the month its own grouping uses, so recent and trash stay correct. The detail the web holds of an asset is asked for again when next shown. On every asset event the web also refetches the month list, since flags (favorite, archive, trash) change the counts of the views as much as creating or removing does; events are already batched during imports.
  - `album.changed` with the album ids, `{ "albums": [{ "id" }] }`, batched like the asset events, only when something changed: assets added or removed, the album renamed, or an album created or deleted (for example by `kura-cli upload --album` or another device), and, from 1.0, to a member when the album is shared with them, unshared or left, so an open album and the album list update.
  - Asset changes also move album counts, date ranges and covers (trash, restore, purge, a new thumbnail), so on every asset event the web also refetches the album list and the open album's header, without working out which albums were touched.
- `notifications.changed` (1.0) when one of the user's [notifications](notifications.md) appears, changes, is read or is dismissed.

## In the web

- `EventSource` cannot see status codes and retries forever, so when the connection fails the web checks `GET /api/v1/me`: a `401` there sends the user to the login page ([frontend](frontend.md)), and a network error, an error answer or none in 10 s shows a "No connection, retrying" notice until it comes back (thumbnails already fall back to their ThumbHash, [media](media.md)). The web opens another stream 3 s after each check.
- The first stream of a page opens before its screens ask for their data, so nothing is refetched when it opens, unless it failed before.
- A refetch is never cut short by the next event: what changes meanwhile is asked for once more when it ends, so a long import cannot keep a month from loading.
- A tab hidden for a minute closes its stream, unless it has uploads running, and reopens it when visible again, refetching everything as on any reconnect; so many open tabs never use up the browser's connections per host (six over HTTP/1.1).
- Logging out and any `401` close the stream ([frontend](frontend.md)).
