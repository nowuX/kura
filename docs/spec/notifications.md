# Notifications (1.0)

> Part of the [Kura spec](../spec.md). Related: [accounts](accounts.md), [api](api.md), [frontend](frontend.md).

In-app notifications, from 1.0: a bell in the top bar for things a user should know or act on. No email ([not on the roadmap](roadmap.md#not-on-the-roadmap)) and no push (it would come with the Android app).

- **Two classes**:
  - **Events**, something that happened once (an album shared with you, a new sign-in, a security change), stored in a table with a read state.
  - **States**, something true right now (a sign-in lock, quota, low disk space, integrity findings), derived from what `api` already knows and shown while they hold, so they never need storing, re-arming or cleaning up.
- **Kind and data, never text**: the server sends a `kind` and structured `data`; the web renders each kind from the message catalogs, with plurals. Kinds are added only with a feature that needs them; there are no per-kind preferences, so a kind that turns out to be noise is removed instead.
- **API** (`full` scope, own notifications only; `403 auth.password_change_required` during a [forced password change](accounts.md#passwords-and-user-names)):
  - `GET /api/v1/notifications` → `{ items, unread_count }`. Each item has `id`, `kind`, `created_at` and `data`. Active states come first, then every stored event, newest first, so a flood of one kind (album shares) never pushes security notices out of the panel.
  - `POST /api/v1/notifications/read` with `{ ids }` marks events read; ids of states are ignored. `POST /api/v1/notifications/<id>/dismiss` deletes an event or dismisses a state that allows it.
  - SSE `notifications.changed`, a hint like `album.changed`, sent after the change commits whenever one appears, changes, is read or dismissed, so every device of the user refetches ([events](events.md)).
- **UI**: a bell in the top bar (desktop and phones) with `unread_count`; it opens a panel with the states on top, then the events, each with its time, text and action. Opening it marks the visible events read; states stay while they hold. Empty state: "No notifications".

## Events

- Table `notifications (id UUIDv7, user_id, kind, target_id, data, read_at)`; `created_at` comes from the id. A row is inserted in the same transaction as the event that causes it, one row per event (never merged into lists), and `notifications.changed` goes out after the commit.
- At most 50 per user and kind: inserting one more deletes the oldest of the same kind, so nobody can flood someone's bell (for example by sharing 500 albums with them) or push their security notices out with album shares. There is no retention period: the cap is the only bound. They are deleted with the user and are not in the deletion backup ([deletion](deletion.md)).
- Read state is per user, shared by all their devices. Someone holding a stolen session can mark events read; the [sign-in lock](#states) and [new sign-in](#events) notices are the warning, not a guarantee, as with dismissing `sign_in_locked`.

| Kind | When | Shows | Action |
|---|---|---|---|
| `album_shared` | A new share is created for the user ([sharing](sharing.md#shared-albums-10)); sharing again is idempotent and adds nothing | The album's current name and its owner's name, read when listed, so a rename never leaves it stale | Opens the album |
| `new_sign_in` | Every new session or API key of the user, except the owner's first session at setup | The token's name ("Firefox on Linux", a key's name) and how it was created: password, OIDC with its provider, or a key created from a session. No IP: tokens store none, and notifications would keep one indefinitely | "Not you? End it" revokes that token; hidden when it is the token reading or is already gone. The token reading sees its own as "This device", not counted as unread |
| `account_changed` | The password changed by the user, reset by the owner or by `api reset-owner-password`; an OIDC identity linked or unlinked, one notice when the owner removes all of them | What changed and who did it | Links to the account page |

- `target_id` is the album for `album_shared` and the token for `new_sign_in`. When a share ends (unshared, left, album or user deleted), its `album_shared` row is deleted in the same transaction, read or not, and the user gets `notifications.changed`, so a notice never points to an album they can no longer see.

## States

| Kind | For | Shown while | Dismiss |
|---|---|---|---|
| `sign_in_locked` | The user | Below | Through its actions |
| `quota` | The user | Their [storage use](data-model.md#storage-use-10) is at least 90 % of their quota ("full" at 100 %), computed with the usual sum when the list is read | No: freeing space or a higher quota clears it. Links to the trash |
| `low_disk_space` | The owner | Free space on the data disk is below twice `min_free_space` ([ingest](ingest.md#upload-gates)); it clears once it is back above 2.2 times, so it does not flicker. Below the reserve itself it also says that uploads and processing are paused ([pipeline](pipeline.md)) until space is freed. Checked by the background loop every few minutes and kept in memory, so it works even when the disk is full | No |
| `integrity_findings` | The owner | The last completed [integrity check](maintenance.md#integrity-check-10) found anything; links to the Integrity tab | Yes: a flag on that report, since fixing it can take days. A clean run clears it; an interrupted one changes nothing |

### `sign_in_locked`

- Created when [failed sign-ins](accounts.md#failed-sign-ins) lock a key for an existing, active user. One per user, collecting the locked sources: each IP (IPv6 shown as the `/64` the lock uses), web or CLI, and the time, keeping the last 10 plus a count of the rest, so a flood from many addresses cannot grow it without bound. It lives in `api`'s memory, never in the DB, so the login path writes nothing; it stays for 24 h after the last lock, even when the locks themselves end sooner, so the user learns about it at their next sign-in, and an `api` restart clears it with the locks.
- Text, with plurals: "Someone failed to sign in to your account 3 times from 203.0.113.7 (web), and sign-in from there was locked. Was this you?"
- **It was me**: clears every lock and wait for the user's name and removes the notice. It asks for the current password (`POST /api/v1/me/clear-sign-in-locks` with `{ current_password }`, [re-authenticated](accounts.md#roles-and-re-authentication)): otherwise someone with a stolen session could try three passwords, unlock, and keep guessing forever.
- **It wasn't me**: removes the notice and links to the account page to change the password or end the other sessions. The locks stay.
- The owner's unlock or a password reset also removes it.
