# Sharing

> Part of the [Kura spec](../spec.md). Related: [data-model](data-model.md), [accounts](accounts.md), [api](api.md#sharing), [frontend-screens](frontend-screens.md), [security](security.md).

Who can see an asset besides its owner: albums shared between users and public links for people without an account, both 1.0. Albums themselves are in the [data model](data-model.md#albums).

## Access rule

- Access to an asset comes only from its owner: the owner sees it, and someone else sees it only through one of the owner's albums shared with them, or through a public link the owner created.
- **An album holds only its owner's assets**: `album_add` refuses anyone else's, as favorite and archive do. So whoever may see an album sees all of it except trashed and purging assets, and its item count, capture date range and cover are the album's own, the same for every member and for its public links. Unsharing takes effect everywhere at once, and nobody can re-share someone else's photo. The album list and a shared album's buckets are measured with 100,000 assets per user, with the indexes that takes.
- A trashed asset is visible only to its owner.
- Favorite, archive and trash are the owner's flags. In an album shared with them, a member gets `favorite: false` and `archived: false` on every asset and cannot use those actions (a bulk request naming one fails whole). Albums in API responses carry `owned`, so the web shows the owner's actions only in the user's own albums.

## Shared albums (1.0)

- **Sharing**: the album owner shares it from the album's menu ("Share"), with their password ([re-authentication](accounts.md#roles-and-re-authentication)), so a stolen session cannot share the library with an account its holder controls. The dialog lists the instance's active users by name only, never anything else about them and not the caller, and the current members, each with a remove button. It warns: "Members can download the originals, which include their location".
- **Members are viewers** (roles in shared albums are [planned](roadmap.md)): they browse the album, open the viewer and download originals. They cannot add or remove assets, upload into the album, rename, delete or share it, or create public links to it.
- **Leaving**: a member can leave the album ("Leave album"), which removes only their own share.
- Shared assets appear only inside the shared album, never in the member's timeline, favorites, recently added, search or trash.
- **Notice**: the member gets an `album_shared` [notification](notifications.md#events) (email is [not on the roadmap](roadmap.md#not-on-the-roadmap)), deleted if the share ends, and the album appears in their album list with "by <user>", sorted by its last change like any other.
- **Users who leave the instance**: a disabled owner's albums stay visible to their members. Disabled members stay in the members list so the owner can remove them, but disabled users cannot be added. Deleting either user removes their shares with the rest of their data ([deletion](deletion.md)).
- **Events**: sharing, unsharing and leaving send `album.changed` to the affected member. Events that take access away (unsharing, leaving, trashing or purging an asset) also go to whoever could see the asset or album just before the change, so their screens drop it ([events](events.md)).

## Public links (1.0)

- **Creating**: any user can create a link to an album they own or to one of their assets (not one in the trash: `404`), with their password, which turning originals on later also asks for ([re-authentication](accounts.md#roles-and-re-authentication)): a link outlives the session that made it. Several links to the same target are allowed, up to `public_links_per_user` links per user (500 by default, [configuration](configuration.md#limits); `409 link.limit_reached`), so links cannot grow the DB outside any quota.
- **Owner rule**: only an album's owner links it, and an album holds only its owner's assets, so nobody can publish someone else's photo; a link serves the album's assets except trashed and purging ones.
- **What a link serves**: thumbnails and previews, which carry no metadata ([derived images](derived-images.md)). Originals keep their full EXIF, GPS included, and are never altered, so each link has one option, **allow originals**, off by default, and the web warns that originals include their location.
  - With it, the page offers single-file downloads (never a ZIP) and plays videos.
  - Without it, file names are not exposed and a video shows its preview frame with a note, since playing it means serving the original.
  - Expiry, password and a custom slug are [planned](roadmap.md).
- **Token**: 256 random bits, valid only for its album or asset and revocable at any time. Unlike [the other tokens](accounts.md#tokens-and-sessions) it is stored as is, so the owner can copy the URL (`<public_url>/s/<token>`) again at any time from the share dialog or the shared links page instead of creating a new link; a stolen DB therefore yields working links, an [accepted risk](security.md#accepted-risks). In [Profile C](deployment.md) the dialog notes that only people who can reach the instance (the LAN or the tailnet) can open it, and that it travels unencrypted on the LAN.
- **Public page** (`/s/<token>`, viewer at `/s/<token>/photos/<assetId>`): its own shell with no sidebar, login, session check or SSE; it loads fresh data on each visit. It shows the album name (never the owner's), the timeline's grid grouped by capture day, the viewer without the info panel, and the "Source code" link ([licensing](licensing.md)). No private data: no favorite, archived or trashed flags, EXIF or location. Asset ids are UUIDv7, so the upload time can be read from them ([accepted risks](security.md#accepted-risks)).
- **Lifecycle**: deleting the album deletes its links, and purging an asset deletes links to it. A trashed asset answers `404` until it is restored. Links of a user who is not `active` answer `404`. Deleting a user deletes their links, which are not part of the backup ([deletion](deletion.md)).
- Invalid, revoked and out-of-scope requests all answer the same `404`, so a link never reveals what exists. The public API only reads: it stores no last-use time.
- Headers for public routes are in [security](security.md#http-headers-and-media), and their log redaction in [security](security.md#runtime-and-build).

## Data

- `album_shares(album_id, user_id, created_at)`, primary key `(album_id, user_id)`.
- `public_links(id, user_id, album_id, asset_id, token, allow_original, created_at)`, with exactly one of `album_id` and `asset_id` set.
