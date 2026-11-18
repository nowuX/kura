# Frontend: screens

> Part of the [Kura spec](../spec.md). Related: [frontend](frontend.md), [frontend-grid](frontend-grid.md), [api](api.md).

Login, albums, library and trash, account and the admin panel. The grid they reuse is in [frontend-grid](frontend-grid.md); technologies and navigation are in [frontend](frontend.md).

**Login** (`/login`):
- A centered card (full width on phones) with the logo, user name and password fields, and the sign-in button. Theme and language use the choices stored on this device, if any, and otherwise follow the system and the browser; a language selector in the corner stores its choice in `localStorage`, since there is no account yet.
- Native `<form>` with `autocomplete="username"` and `autocomplete="current-password"`, so password managers fill it.
- No sign-up link (no open registration) and no email recovery (no SMTP): only the note "Forgot your password? Ask an administrator to reset it". The bootstrap admin recovers by editing `kura.toml` ([data model](data-model.md)).
- An OIDC button (v1), only when a provider is configured.
- No server version shown, the same reason `GET /api/v1/server` needs authentication.
- Errors: any credential failure shows one message, "wrong user name or password" (`auth.invalid_credentials`); a `429` from the proxy shows "too many attempts, wait a moment".
- `?next=` brings the user back to the route a `401` sent them from. Only internal paths are accepted (starting with `/`, not `//`), so no login link can send someone to another site after signing in.
- With a valid session, `/login` redirects to `/`. Logging out returns to `/login`.

**Albums** (MVP):
- **List** (`/albums`): a grid of cards (two columns on phones, more as width allows) with cover, name, item count and capture date range. The cover is the album's asset with the newest capture date (the first one in its grid), cropped to a square: the one exception to "never cropped", since a card needs a fixed shape; an empty album shows a placeholder. In the MVP the order is fixed, last changed first (assets added, renamed), so the album being filled stays on top. A sort selector arrives in v1: last changed, name or item count, ascending or descending. Albums shared with the user (v1) appear in the same list with "by <user>". Empty state: "No albums yet", the create button, and the hint "or select photos in the timeline and choose *Add to album*".
- **Album** (`/albums/<id>`): header with back link, name, item count, date range, "Add photos" and a menu (Rename, Delete). Below, the timeline's grid ([frontend-grid](frontend-grid.md)) with `?album=<id>`: justified rows grouped by day, newest first. Archived assets still show; trashed ones do not ([data model](data-model.md)).
- **Creating**: a dialog asks for the name (`album.name_taken` if the user already has it) and opens the new, empty album. An empty album is valid.
- **Adding**: "Add photos" opens the timeline in selection mode; from any grid, "Add to album" opens a dialog with a search field and "New album" on top. Both use the bulk `album_add` ([API](api.md#assets)). Uploading from an album page (button or drop) uploads into that album, duplicates included (see Upload in [frontend-grid](frontend-grid.md)).
- **Selection actions in an album**: "Remove from album", kept apart from "Move to trash" so the two are never confused, plus favorite, archive and download.
- **Deleting** asks for confirmation: "The photos are not deleted, only the album".
- The viewer nests under the album (`/albums/<id>/photos/<assetId>`), so arrows go through the album only.

**Library**:
- `/library` (phones only): a plain list of the Library screens (Favorites, Recently added, Archive, Trash) and, from v1, the Utilities ones. No counts, so no extra endpoint. On desktop these items are in the sidebar.
- Favorites, Recently added and Archive are the timeline's grid ([frontend-grid](frontend-grid.md)) with their filter ([API](api.md#timeline)), plus the usual selection actions (favorite, add to album, archive or unarchive, trash, download):

  | Screen | Grouped by | Own action | Empty state |
  |---|---|---|---|
  | Favorites | Capture date | "Remove from favorites" | "Mark photos with ♡ to see them here" |
  | Recently added | Upload day ("Uploaded today", "Nov 12") | — | "No photos yet" |
  | Archive | Capture date | "Unarchive" | "Archived photos stay out of the timeline but remain in their albums" |

- **Trash** (`/trash`):
  - Grouped by deletion day ("Deleted today", "Deleted on Nov 2"). A fixed note on top gives the retention ("Items are deleted forever after 30 days", from `trash_retention_days`) and each thumbnail shows the days it has left, from `trashed_at`.
  - Header actions: "Restore all" (no confirmation, it can be undone) and "Empty trash".
  - Selection actions: only "Restore" and "Delete permanently". Favorite, album and download make no sense on something about to be deleted. The viewer opened from the trash offers the same two.
  - "Empty trash" and "Delete permanently" confirm with the count: "47 items will be deleted forever. This cannot be undone."
  - Empty state: "The trash is empty".

**Account** (`/account`): one page with sections, no sub-routes.
- Header: user name and role. Storage use and quota join it in v1.
- **Password**: current and new password, with a show button on the new one instead of a confirmation field. The note says other sessions will end and API keys keep working. The bootstrap admin sees "Your password is set in `kura.toml`" instead of the form; OIDC users (v1) do not see the section.
- **Preferences** (on this device): language (Automatic, Español, English) and theme (Automatic, Light, Dark), stored in `localStorage`.
- **Devices and keys**: name, kind (session or key), last use, and "this device" on the current session. Ending a session needs no confirmation (ending the current one logs out). Revoking a key confirms: "kura-cli on *homelab* will stop working". "New API key" asks for a name and shows the secret once, with a copy button and "it will not be shown again"; it is how OIDC users get a key for `kura-cli login --key`. "End other sessions" ends every session but this one and leaves keys alone.

**Admin panel**:

Visible only to admins. The web and `kura-cli` are two faces of the same API: every action here is an endpoint the CLI uses too ([CLI](cli.md)).

Two tabs, Users and Jobs (Settings joins in v1), reached from the avatar menu.

- **Users** (`/admin/users`, MVP):
  - Table with user name, role, state and last use; each row has a menu (reset password, disable/enable, promote/demote, delete).
  - The bootstrap admin is marked "bootstrap" and has no menu: the server refuses every action it would offer. An admin's own row does not offer disable, delete or demote either ([data model](data-model.md)).
  - "New user": name, password (show button, and "Generate", which fills a random 20-character password to copy and hand over) and an "Administrator" checkbox. The password rule applies.
  - "Reset password": the same field with "Generate"; it warns that the user's sessions will end.
  - "Delete" warns that everything of the user is deleted permanently and offers "Save a backup on the server first", checked by default. It always asks to type the user name to confirm, since it cannot be undone. With a backup, the result shows its path. The user's row shows "deleting", with no menu, until the background purge ends; while any row is deleting the table refreshes every 5 s, so it disappears when done.
- **Jobs** (`/admin/jobs`, MVP):
  - Counts per state; the queue shows how many jobs are interactive, so it is clear at a glance whether a big import is holding anything up.
  - Workers with their slots, slots in use and last contact ([pipeline](pipeline.md)).
  - In progress: each leased job with its worker and how long it has been running, so a stuck job stands out.
  - Failed: file name, type, attempts and error, a retry button per row and "Retry all" (the same as `kura-cli admin reprocess --failed`). "Reprocess everything" stays in the CLI; in v1 the settings screen offers it when a format changes.
  - No images: admins do not see other users' photos (the role grants no access to other libraries), so the panel shows file names and errors, never a thumbnail or a link to the asset.
  - Refreshed by polling every 5 s while the page is open (TanStack Query `refetchInterval`), so no job events are added to SSE.
- **Settings** (v1): trash retention, format, quality and size of thumbnails and previews (a change offers to regenerate everything), quotas and usage statistics. Until then application settings keep their measured defaults. Infrastructure settings from `kura.toml` never appear here.
