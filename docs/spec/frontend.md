# Frontend

> Part of the [Kura spec](../spec.md). Related: [frontend-grid](frontend-grid.md), [frontend-screens](frontend-screens.md), [api](api.md), [backend](backend.md), [deployment](deployment.md).

The base every screen shares: technologies, navigation and routes, session, preferences, i18n. The photo grid, upload and viewer are in [frontend-grid](frontend-grid.md); the other screens in [frontend-screens](frontend-screens.md).

| Area | Technology |
|---|---|
| Base | Vite + React + TypeScript (pnpm) |
| Routing | TanStack Router (typed routes and search params) |
| Data | TanStack Query, invalidated by SSE events ([API](api.md#events-sse)) |
| Timeline | TanStack Virtual + justified layout + *time buckets* endpoint ([layout](frontend-grid.md)) |
| Forms | Native `<form>` + `FormData`, HTML validation attributes. `api` is the only source of validation rules and returns error codes |
| Tables | Plain `<table>` styled with shadcn/ui |
| API client | @hey-api/openapi-ts with the TanStack Query plugin |
| UI | Tailwind v4 + shadcn/ui + lucide |
| i18n | Paraglide JS (`es`, `en`) |
| Viewer | PhotoSwipe |
| Video | Native `<video>` |
| Upload | `XMLHttpRequest` per file (the only browser API with upload progress), bounded concurrency |
| Quality | Vitest, Playwright, Biome |

**Added only when a screen needs them**:
- TanStack Form, for large forms (v1 metadata editing, admin settings).
- Zod, generated from the OpenAPI spec by @hey-api/openapi-ts, never hand-written, so validation rules are never duplicated.
- TanStack Table, for screens that sort, filter or paginate many rows.

**Navigation**:
- Desktop: a flat sidebar (collapsing to a rail on medium widths) with **Photos** and **Albums**, then a **Library** group (Favorites, Recently added, Archive, Trash) and, from v1, a **Utilities** group for rarely used screens (Shared links; later, duplicates). A group with no screens yet is not shown.
- Phones: a bottom bar with three destinations, **Photos**, **Albums** and **Library**. Library opens a page listing the Library and Utilities screens. Anything added later goes into Library or Utilities, so the bar stays at three (Material guidance: 3 to 5).
- Top bar: upload button, search field (v1) and the avatar menu with Account, Administration (admins only) and Log out. Account and admin never take sidebar space.
- Upload is not a screen: the button and dropping files on a grid open a progress panel that stays visible while navigating.
- There is no Explore page ([roadmap](roadmap.md)): people (planned) would be a Library screen and semantic search goes through the search field.

| Route | Screen | Phase |
|---|---|---|
| `/login` | Login | MVP |
| `/` | Photos (timeline) | MVP |
| `/albums`, `/albums/<id>` | Album list and album. Albums shared with the user (v1) appear in the same list, marked with their owner | MVP |
| `/library` | On phones, the list of Library and Utilities screens | MVP |
| `/favorites`, `/recent`, `/archive`, `/trash` | Grids with their filter ([API](api.md#timeline)) | MVP |
| `…/photos/<assetId>` | Viewer, nested under the grid it was opened from (for example `/albums/<id>/photos/<assetId>`), so arrows follow that grid's order and "back" returns to the same place | MVP |
| `/account` | Password, language, theme, devices and keys | MVP |
| `/admin/users`, `/admin/jobs`, `/admin/settings` | Admin panel ([screens](frontend-screens.md)) | MVP; settings v1 |
| `/shared-links` | Shared links (Utilities) | v1 |
| `/search?…` | Search results, in the same grid | v1 |
| `*` | Not found. Also shown when a route points to something that does not exist or the user cannot see (`404` or `403` from `api`), so the web never reveals whether it exists | MVP |

**Preferences**: language and theme follow the browser and the system. A choice made in the UI is stored in `localStorage`, per device, with no DB table, the same reasoning as the time zone ([data model](data-model.md)).

**Session**: any `401` sends the user to the login page and back to the same route afterwards. `EventSource` cannot see status codes and retries forever, so when the SSE connection fails the web checks `GET /api/v1/me`; a `401` there sends the user to the login page, and a network error shows a "No connection, retrying" notice until it comes back (thumbnails already fall back to their ThumbHash, [deployment](deployment.md)). Logging out clears the TanStack Query cache and closes the SSE connection, so on a shared device the next user never glimpses the previous one's data. An error code without a translation shows a generic message with the code.

**Browser support**: current evergreen browsers and Safari 16.4 or later (AVIF previews need Safari 16+).

**i18n**: every UI string comes from the message catalogs (`messages/es.json`, `messages/en.json`), never hardcoded. The backend returns error codes (`asset.duplicate`, `asset.unsupported_format`, format in [API](api.md#conventions)) and the frontend translates them. Dates and numbers are formatted with the user's locale. Plurals ("1 day" / "30 days", "1 item" / "47 items") use Paraglide variants over `Intl.PluralRules`, never concatenated text.

**Why not a Rust frontend framework**: [Topcoat](https://github.com/tokio-rs/topcoat) (Tokio, 2026) was evaluated and discarded. It is server-rendered with HTMX-like reactivity, experimental (0.x), and does not cover the client-heavy core of a photo app: virtualized timeline, viewer and uploader.
