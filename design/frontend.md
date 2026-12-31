# Frontend

> Part of the [Kura spec](README.md). Related: [frontend-grid](frontend-grid.md), [frontend-screens](frontend-screens.md), [api](api.md), [backend](backend.md), [deployment](deployment.md).

The base every screen shares: technologies, navigation and routes, session, preferences, i18n. The photo grid, upload and viewer are in [frontend-grid](frontend-grid.md); the other screens in [frontend-screens](frontend-screens.md).

| Area | Technology |
|---|---|
| Base | Vite + React + TypeScript (pnpm) |
| Routing | TanStack Router (typed routes and search params) |
| Data | TanStack Query, invalidated by SSE events ([events](events.md)) |
| Timeline | TanStack Virtual + justified layout + *time buckets* endpoint ([layout](frontend-grid.md)) |
| Forms | Native `<form>` + `FormData`, HTML validation attributes. `api` is the only source of validation rules and returns error codes |
| Tables | Plain `<table>` styled with shadcn/ui |
| API client | @hey-api/openapi-ts with the TanStack Query plugin |
| UI | Tailwind v4 + shadcn/ui (Radix base, neutral palette) + lucide, in the system font |
| i18n | Paraglide JS (`es`, `en`) |
| Viewer | PhotoSwipe |
| Video | Native `<video>` |
| Upload | `XMLHttpRequest` per file (the only browser API with upload progress), bounded concurrency |
| Quality | Vitest, Playwright, Biome |

**Added only when a screen needs them**:
- Zod, generated from the OpenAPI spec by @hey-api/openapi-ts, never hand-written, so validation rules are never duplicated.

**Navigation**:
- Desktop: a flat sidebar (collapsing to a rail of icons on medium widths, under 1024 px) with **Photos** and **Albums**, then a **Library** group (Favorites, Recently added, Archive, Trash) and, from 1.0, a **Utilities** group for rarely used screens (Shared links; later, duplicates). A group with no screens yet is not shown.
- Phones (under 768 px): a bottom bar with three destinations, **Photos**, **Albums** and **Library**. Library opens a page listing the Library and Utilities screens. Anything added later goes into Library or Utilities, so the bar stays at three (Material guidance: 3 to 5).
- What takes the focus with the keyboard scrolls clear of the top bar and the bottom one, never under them.
- The logo and the name "Kura" head the sidebar; the rail shows the logo alone, and on phones both are in the top bar. They link to Photos. The logo is also the icon of the tab.
- Top bar: upload button, search field (1.0, `/` focuses it from anywhere), the [notifications](notifications.md) bell (1.0) and the avatar menu with Account, Administration (owner only), Keyboard shortcuts (1.0, the same dialog as `?`, [frontend-grid](frontend-grid.md)) and Log out. Account and admin never take sidebar space.
- Upload is not a screen: the button and dropping files on a grid open a progress panel that stays visible while navigating.
- There is no Explore page ([roadmap](roadmap.md)): people (planned) would be a Library screen and semantic search goes through the search field.

| Route | Screen | Phase |
|---|---|---|
| `/login`, `/setup` | Login, and the first-run setup that creates the owner ([accounts](accounts.md#owner-and-setup)) | MVP |
| `/` | Photos (timeline) | MVP |
| `/albums`, `/albums/<id>` | Album list and album. Albums shared with the user (1.0) appear in the same list, marked with their owner | MVP |
| `/albums/<id>/add` | "Add photos" to an album: the timeline in selection mode ([frontend-screens](frontend-screens.md)) | MVP |
| `/library` | On phones, the list of Library and Utilities screens | MVP |
| `/favorites`, `/recent`, `/archive`, `/trash` | Grids with their filter ([API](api.md#timeline)) | MVP |
| `…/photos/<assetId>` | Viewer, nested under the grid it was opened from (for example `/albums/<id>/photos/<assetId>`), so arrows follow that grid's order and "back" returns to the same place | MVP |
| `/account` | Password, language, theme, devices and keys | MVP |
| `/admin/users`, `/admin/jobs`, `/admin/integrity` | Admin panel ([screens](frontend-screens.md)) | MVP; integrity 1.0 |
| `/shared-links` | Shared links (Utilities) | 1.0 |
| `/s/<token>`, `/s/<token>/photos/<assetId>` | Public link page and its viewer, outside the session: no login, `/me`, `/server` or SSE, so no `401` redirect ([sharing](sharing.md#public-links-10)) | 1.0 |
| `/search?…` | Search results, in the same grid; the viewer nests at `/search/photos/<assetId>?…` so arrows follow the results ([screens](frontend-screens.md)) | 1.0 |
| `*` | Not found. Also shown when a route points to something that does not exist or the user cannot see (`404` or `403` from `api`), so the web never reveals whether it exists | MVP |

**Preferences**: language and theme follow the browser and the system; the language is matched by the browser's base tag (`es-MX` → `es`), with `en` when none matches. A choice made in the UI is stored in `localStorage`, per device (Automatic stores nothing; where the browser blocks storage the choice lasts until the page closes), followed by the other tabs and applied without a reload, with no DB table, the same reasoning as the time zone ([data model](data-model.md#dates-and-time-zones)). Changing the language draws the app again, and the focus stays on the selector.

**Forced password change** (1.0): when `GET /api/v1/me` reports `must_change_password`, a "Choose your password" screen gates the whole app before it opens SSE or fetches `/server`: current and new password, the rule, and Log out; then the user goes on to the route they were heading to. Public pages (`/s/*`) are outside the gate ([accounts](accounts.md#passwords-and-user-names)).

**Session**: any `401` sends the user to the login page and back to the same route afterwards. A failed or idle event stream is handled as in [events](events.md#in-the-web). Logging out and any `401` clear the TanStack Query cache and close the SSE connection, and signing in starts from an empty cache, so on a shared device the next user never glimpses the previous one's data, even when the previous session expired or was ended from another device. Logging out, a `401` and signing in are also announced to the other tabs (`BroadcastChannel`), which drop their cache and reload, so a tab left hidden never shows the previous user's data to the next one; logging out or any `401` also aborts the uploads in progress and empties the upload queue, so queued files never land in the next account. Every one of these changes empties the screen and loads the page again, replacing its history entry, so no query, request or cached screen of the previous user is left in memory or behind the browser's "back"; a page the browser restores from its back/forward cache reloads too. A `401` with no session open (the first load) only leads to the login. An error code without a translation shows a generic message with the code, an answer without a code the generic message alone, and no answer at all "Could not reach the server". A query is repeated up to three times when `api` fails (`5xx`) or does not answer, never when it refuses.

**Loading and errors** never replace the whole screen:
- The session is confirmed (`GET /me`) before anything inside the shell starts: no loader, query or stream runs earlier. While it is not known, the frame (navigation and top bar) is drawn with the wait or the error in its content, the upload button disabled, an empty circle in place of the avatar, and nothing that depends on the user. `/login` and `/setup` draw their card with the wait or the error inside, and the form only once its conditions hold. A wait shows after 200 ms, so a quick answer or redirect shows none. The browser stores no hint of whether there is a session: `api` decides.
- Inside a screen, what does not depend on data (title, buttons, tabs) is always drawn, and the wait and the error appear only in the part that does: each component asks for the data it shows and has its own loading and error states, instead of the route's loader, whose wait and error would replace the screen. The routes' own are only a fallback, and answer only for data that decides whether the screen exists (an album the user cannot see).

**Browser support**: current evergreen browsers and Safari 16.4 or later (AVIF previews need Safari 16+).

**Without a secure context** ([Profile C](deployment.md), plain HTTP on a LAN or Tailscale IP): the web uses only APIs that exist there, or checks `isSecureContext` first. `crypto.getRandomValues` is used, never `crypto.randomUUID` or `crypto.subtle`. Values to copy (a public link URL, a new API key, the path of a user's backup) always sit in a read-only field, and a generated password in its field, shown as text; the copy button uses the clipboard when it exists, else `document.execCommand('copy')`, and if that fails it leaves the text selected with "Copy it manually". It never shows an error.

**i18n**: every UI string comes from the message catalogs (`messages/es.json`, `messages/en.json`), never hardcoded. The backend returns error codes (`asset.duplicate`, `asset.unsupported_format`, format in [API](api.md#conventions)) and the frontend translates them. Dates and numbers are formatted with the user's locale. Plurals ("1 day" / "30 days", "1 item" / "47 items") use Paraglide variants over `Intl.PluralRules`, never concatenated text.

**Why not a Rust frontend framework**: [Topcoat](https://github.com/tokio-rs/topcoat) (Tokio, 2026) was evaluated and discarded. It is server-rendered with HTMX-like reactivity, experimental (0.x), and does not cover the client-heavy core of a photo app: virtualized timeline, viewer and uploader.
