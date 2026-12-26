# Frontend: screens

> Part of the [Kura spec](README.md). Related: [frontend](frontend.md), [frontend-grid](frontend-grid.md), [api](api.md).

Login and first-run setup, albums, sharing and shared links, search, library and trash, account and the admin panel. The grid they reuse is in [frontend-grid](frontend-grid.md); technologies and navigation are in [frontend](frontend.md).

**Login** (`/login`):
- A centered card (full width on phones) with the logo and the name "Kura", user name and password fields, and the sign-in button. Theme and language use the choices stored on this device, if any, and otherwise follow the system and the browser; a language selector in the corner stores its choice in `localStorage`, since there is no account yet.
- Native `<form>` with `autocomplete="username"` and `autocomplete="current-password"`, so password managers fill it.
- No sign-up link (no open registration) and no email recovery (no SMTP): only the note "Forgot your password? Ask the server's owner to reset it". The owner recovers with a command on the server ([accounts](accounts.md#owner-and-setup)).
- OIDC (1.0): below the form, one "Sign in with <name>" button per provider in `GET /api/v1/auth/providers`, none when there are none ([oidc](oidc.md)). Errors from a provider sign-in come back as `?error=`: `oidc_no_account` shows "No active Kura account is linked to this external account. Sign in with your password and link it from your account page." and `oidc_failed` "Could not sign in. Try again."
- No server version shown, the same reason `GET /api/v1/server` needs authentication.
- A "Source code" link in the footer, required by the AGPL ([licensing](licensing.md)).
- Errors: any credential failure shows one message, "wrong user name or password" (`auth.invalid_credentials`); `auth.too_many_attempts` shows "Too many failed attempts. Try again in N seconds." (in minutes, rounded up, from 60 s), `auth.locked` "Sign-in is locked for this account from this network. Try again in N minutes, or ask the server's owner to unlock it." ([failed sign-ins](accounts.md#failed-sign-ins)), and `auth.busy` or a proxy `429` "too many attempts, wait a moment".
- `?next=` brings the user back to the route a `401` sent them from. It is resolved with `new URL(next, location.origin)` and accepted only if the result has the same origin; a prefix check is not enough, since browsers read `/\evil.com` as `//evil.com`. So no login link can send someone to another site after signing in.
- With a valid session, `/login` redirects to `/`. Logging out returns to `/login`.

**Setup** (`/setup`, MVP): shown instead of the login while `GET /api/v1/setup` says it is needed, and unreachable afterwards. The same card as the login, with its language selector and footer, asks for the setup code ("Find it in the server log: `docker compose logs api`"), the owner's name and password (show button), then signs in. A wrong code marks that field.

**Albums** (MVP):
- **List** (`/albums`): a grid of cards (two columns on phones, more as width allows) with cover, name, item count and capture date range. The cover is the album's newest asset that has a thumbnail (one still processing or failed is skipped), cropped to a square: the one exception to "never cropped", since a card needs a fixed shape; an empty album shows a placeholder. In the MVP the order is fixed, last changed first (assets added, renamed), so the album being filled stays on top. A sort selector arrives in 1.0: last changed, name or item count, ascending or descending, remembered per device in `localStorage` like the theme. Name order is natural and case-insensitive in the UI language ("Trip 2" before "Trip 10"). Albums shared with the user (1.0) appear in the same list with "by <user>" (see Sharing below). Empty state: "No albums yet", the create button, and the hint "or select photos in the timeline and choose *Add to album*".
- **Album** (`/albums/<id>`): header with back link, name, item count, date range, "Add photos" and a menu (Rename, Delete; from 1.0 also Share and Download album, the latter hidden when the album is empty). Below, the timeline's grid ([frontend-grid](frontend-grid.md)) with `?album=<id>`: justified rows grouped by day, newest first. Archived assets still show; trashed ones do not ([data model](data-model.md#archive-and-trash)).
- **Creating**: a dialog asks for the name (`album.name_taken` if the user already has it) and opens the new, empty album. An empty album is valid.
- **Adding**: "Add photos" opens `/albums/<id>/add`, the timeline in selection mode: a click on a photo, a tap or `Enter` selects or deselects it instead of opening the viewer, and the checks always show. The top bar shows "Add to «name»", the count, Cancel and Add (disabled while nothing is selected). Add sends `album_add` in batches of 1000 and returns to the album; one that fails stops there, as in the selection bar, with the assets not added still selected. Cancel or `Esc` returns with no change. From any grid but the trash, and from the viewer, "Add to album" opens a dialog listing the user's albums (last changed first) under a search field that filters them. Typing a name no album has offers to create it: the album is created with the assets in it. There is no separate "New album" button; with no albums, the field is the way to create one. Either way the user stays where they were, the selection kept, with a notice "Added to «name»" that opens the album and goes after a few seconds, unless the pointer or the focus is on it. Both use the bulk `album_add` ([API](api.md#assets)). Uploading from an album page (button or drop), or dropping files on its "Add photos", uploads into that album, duplicates included (see Upload in [frontend-grid](frontend-grid.md)).
- **Selection actions in an album**: "Remove from album", kept apart from "Move to trash" so the two are never confused, plus favorite, archive, add to album, download and, from 1.0, edit date.
- **Deleting** asks for confirmation: "The photos are not deleted, only the album".
- The viewer nests under the album (`/albums/<id>/photos/<assetId>`), so arrows go through the album only.

**Sharing** (1.0, rules in [sharing](sharing.md)):
- **Share dialog** (album menu, owner only): a user picker (active users by name), with "Your password" to add someone, the members with a remove button, and the warning that members can download originals with their location. Below, a **Public link** section: "Create link" with the "Allow originals" switch (and its location warning) and "Your password" (also asked when the switch is turned on later) shows the URL with a copy button; the album's existing links are listed with a copy button, that switch and delete.
- **A shared album, seen by a member**: the header has no "Add photos", the menu only "Download album" and "Leave album" (with confirmation), and dropping files does not upload. The selection bar and the viewer offer only download; favorite, archive, trash, add to album, edit date and create public link are hidden, and `Delete` does nothing.
- **Single asset**: the viewer's menu has "Create public link" for the user's own assets, with the same switch and copy button.
- **Shared links** (`/shared-links`, Utilities): the user's links with their target (album name or thumbnail; an asset in the trash is marked), the "Allow originals" switch, creation date, a copy button and delete, confirmed with "Anyone with this link will lose access". Empty state: "No shared links".
- **Public page** (`/s/<token>`): a bar with the album name or, for a single-asset link with "Allow originals", the download button (an album link downloads one file at a time from the viewer, never a ZIP); the timeline's grid grouped by capture day and the viewer, without the info panel; the "Source code" link in the footer. A link that does not work shows a plain "This link is not available".

**Search** (1.0, filters in [API](api.md#search)):
- The top-bar field searches the text on Enter; `/` focuses it from any screen. A filter button opens a panel with the normal filters: type (all, photos, videos), capture date range, favorites, archived and in album (each all, yes or no). "More filters" expands the advanced ones: camera (a picker filled from the cameras list each time it opens), file size, format, orientation, video duration and upload date. While an advanced filter is active, that section stays open and shows how many are set.
- Every filter lives in the URL (`/search?q=…&type=…`), so back, forward and reload keep the search. On phones the field is an icon that opens the search page.
- Results show the total and the timeline's selection actions with archive or unarchive, since they mix archived assets. Empty: "No results". With no text and no filter, only the filter panel shows.

**Library**:
- `/library` (phones only): a plain list of the Library screens (Favorites, Recently added, Archive, Trash) and, from 1.0, the Utilities ones. No counts, so no extra endpoint. On desktop these items are in the sidebar.
- Favorites, Recently added and Archive are the timeline's grid ([frontend-grid](frontend-grid.md)) with their filter ([API](api.md#timeline)), plus the usual selection actions (favorite, add to album, archive or unarchive, trash, download and, from 1.0, edit date):

  | Screen | Grouped by | Own action | Empty state |
  |---|---|---|---|
  | Favorites | Capture date | "Remove from favorites" | "Mark photos with ♡ to see them here" |
  | Recently added | Upload day ("Uploaded today", "Nov 12"), newest first, every asset not archived or trashed ([API](api.md#timeline)) | — | "No photos yet" |
  | Archive | Capture date | "Unarchive" | "Archived photos stay out of the timeline but remain in their albums" |

- **Trash** (`/trash`):
  - Grouped by deletion day ("Deleted today", "Deleted on Nov 2"). A fixed note on top gives the retention ("Items are deleted forever after 30 days", from `trash_retention_days`) and each thumbnail shows the days it has left, from `trashed_at`, rounded up; at 0 or less (the daily purge can take up to a day past the retention) it shows "less than a day".
  - Header action: "Empty trash", shown while the trash has something. Restoring goes through the selection, like any bulk action.
  - Selection actions: only "Restore" and "Delete permanently". Favorite, album and download make no sense on something about to be deleted. The viewer opened from the trash offers the same two.
  - "Empty trash" and "Delete permanently" confirm with the count: "47 items will be deleted forever. This cannot be undone."
  - Empty state: "The trash is empty".

**Account** (`/account`): one page with sections, no sub-routes.
- Header: user name, and "owner" on the owner's account. From 1.0 also storage use: "12.3 GB of 50 GB" with a bar and how much is in the trash (or just the use when there is no quota). Sizes are decimal units, in the API bytes.
- Footer: the "Source code" link, as on the login page ([licensing](licensing.md)).
- **"Your password"**, wherever an action asks for it (this page and the admin panel, [re-authentication](accounts.md#roles-and-re-authentication)), labeled "Current password" on this page and "Your password" in the admin panel, where the same form may ask for another user's: `auth.wrong_password` marks that field; `auth.too_many_attempts` and `auth.locked` show "Too many wrong passwords. Try again in N seconds." (minutes from 60 s), never the sign-in lock message, which the owner's unlock does not apply to.
- **Password**: current and new password, with a show button on the new one instead of a confirmation field. The note says other sessions will end; an "Also revoke API keys" checkbox, unchecked, lists how many keys it would revoke.
- **Sign-in methods** (1.0, only when a provider is configured or the user has a link): each provider with "Linked as maria@example.com" and Unlink, or Link, which asks for the current password and goes to the provider; a link whose provider is no longer configured shows that, with Unlink. Coming back, `?linked=` shows "Linked" and `?error=` the reason (that external account is already linked to another user, this provider is already linked, it failed).
- **Preferences** (on this device): language (Automatic, Español, English), theme (Automatic, Light, Dark) and, from 1.0, "Keyboard shortcuts" (on by default, [frontend-grid](frontend-grid.md)), stored in `localStorage`.
- **Devices and keys**: name, kind (session or key), scope (1.0: full or upload only), last use, and "this device" on the current session. Ending a session needs no confirmation (ending the current one logs out). Revoking a key confirms: "kura-cli on *homelab* will stop working". "New API key" asks for a name, the scope (from 1.0: "Full access" or "Upload only: can add photos, cannot see or delete them") and the current password, and shows the secret once, with a copy button and "it will not be shown again". That dialog cannot be closed while the request is on its way, or the key would be there with its secret never shown. "End other sessions" ends every session but this one and leaves keys alone.

**Admin panel**:

Visible only to the owner. It is the only admin client: `kura-cli` has no admin commands ([CLI](cli.md)), and scripts can call the same API with an API key.

Two tabs, Users and Jobs (Integrity joins in 1.0), reached from the avatar menu.

- **Users** (`/admin/users`, MVP):
  - Table with user name, state and last use ("never" before the first), in the server's order: the owner first, then by name (from 1.0 also storage used / quota and photo and video counts, with a totals row on top summed by the web from the same rows); each row has a menu (reset password, disable or enable by its state, delete). After an action its dialog closes with the list up to date, and the focus goes back to the row's menu, or to the table when the row has none left. An action on a user who is already gone, deleted from another tab, closes its dialog too, and the row goes.
  - Creating a user, enabling a disabled one, resetting a password and deleting ask for "Your password" in the same dialog ([re-authentication](accounts.md#roles-and-re-authentication)); a wrong one marks that field.
  - "Disable" asks for confirmation, with no password: the user's sessions end and their API keys are deleted, which enabling them does not bring back; their library stays.
  - The owner's row is marked "owner" and offers no menu: the owner changes its own password from `/account` ([accounts](accounts.md#owner-and-setup)).
  - Users with a locked sign-in show "Sign-in locked" and an "Unlock sign-in" menu item with "Your password" ([accounts](accounts.md#failed-sign-ins)).
  - Users with a pending forced password change (1.0) show "Password change pending" next to their state while active.
  - OIDC (1.0, only when a provider is configured or someone has a link): the providers each user has linked, and "Remove external sign-ins" in the menu of rows that have any, with "Your password".
  - "Set quota" (1.0): a size in GB, or empty for unlimited, with "Your password".
  - "New user": name, password (show button, and "Generate", which fills a random 20-character password of letters and digits, drawn with `crypto.getRandomValues`, and shows it as text with a copy button, to hand over). The password rule applies. Once the user is created the dialog closes and the password is not shown again; the same goes for a reset.
  - "Reset password": the same field with "Generate"; it warns that the user's sessions will end, and "Also revoke API keys" is checked by default.
  - "Delete" warns that everything of the user is deleted permanently and offers "Save a backup on the server first", checked by default. It always asks to type the user name to confirm, since it cannot be undone: exactly as shown, ignoring only leading and trailing spaces, and a run of spaces counts as one, as the page draws it. The dialog cannot be closed while the request is on its way, which would look like canceling it. With a backup, the result shows its path in a field with a copy button, until the owner closes it. The user's row shows "deleting", with no menu, until the background purge ends; while any row is deleting the table refreshes every 5 s, so it disappears when done.
- **Jobs** (`/admin/jobs`, MVP):
  - Last 7 days, today included: on the left, how many photos and videos were processed in total, and below it the photos, the videos (each with its share) and the failed jobs; on the right, an area chart by day with a line for each of the three. The web adds up the hours `api` sends into the browser's local days (an hour belongs to the day it starts in), and a day with nothing is 0. Pointing at a day, touching it or reaching it with the arrow keys shows its numbers, and screen readers get them as a table. With nothing in the 7 days it says so instead of drawing the chart. It is an SVG drawn by the web, with no chart library; its colors differ for color-blind users too, in both themes, and each comes with its name.
  - Under the chart, on one line, the counts per state; the queue shows how many jobs are interactive, so it is clear at a glance whether a big import is holding anything up.
  - Workers: each one with an open claim or leased jobs, with its free slots and jobs in progress; a worker that stops claiming leaves the list ([pipeline](pipeline.md)).
  - In progress: each leased job with its worker and how long it has been running, so a stuck job stands out.
  - Failed: the total and the 200 most recent, each with file name, media type (photo or video), attempts and error, a retry button per row and "Retry all" (which retries every failed job, listed or not). "Reprocess everything" queues every content again at bulk priority, with a confirmation and "Your password".
  - Each list says when it is empty. With no worker it says so and what it means: "No worker connected: nothing is processed until `codec` runs".
  - No images: the owner does not see other users' photos (administering grants no access to other libraries), so the panel shows file names and errors, never a thumbnail or a link to the asset.
  - Refreshed by polling every 5 s while the page is open (TanStack Query `refetchInterval`), so no job events are added to SSE. If the first load fails, its error stays until "Try again".
- **Integrity** (`/admin/integrity`, 1.0, [integrity check](maintenance.md#integrity-check-10)): the last check (date, duration, files and bytes checked) with the count per category and its entries, and "Check now". While a check runs it shows the files and bytes checked of the total (a count taken when it started), refreshed every 5 s like the jobs screen. A dot on the tab shows when the last check found anything.
