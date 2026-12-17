# Error codes

> Part of the [Kura spec](README.md). Related: [api](api.md#conventions), [frontend](frontend.md).

Every error code the API returns, with its status. The format (`code`, `field`, `message`) and the rules for codes are in the [API conventions](api.md#conventions); the web translates each code from the message catalogs ([frontend](frontend.md)). The rule that answers each one lives in the fragment linked from its row; this table is the index. `design/check_links.py` checks that every code written in the spec is listed here, with the same status, and that every code listed here is used.

## Codes

| Code | Status | When | Rule |
|---|---|---|---|
| `request.body_too_large` | 413 | A body over the request limit (uploads excepted) | [API](api.md#conventions) |
| `request.invalid` | 400 | A malformed request: bad JSON, a wrong type or unknown value, a malformed or missing parameter; `field` names it when there is one | [API](api.md#conventions) |
| `request.origin_invalid` | 403 | A cookie-authenticated write, a session login or setup whose `Origin` is missing or foreign | [security](security.md#sessions-and-authentication) |
| `request.length_required` | 411 | An upload or chunk without `Content-Length` | [ingest](ingest.md#upload-gates) |
| `server.internal` | 500 | An unexpected error; carries `request_id` | [API](api.md#conventions) |
| `server.storage_full` | 507 | A write that adds data below the free-space reserve | [ingest](ingest.md#upload-gates) |
| `setup.invalid_code` | 403 | A wrong setup code; `field` is `code` | [accounts](accounts.md#owner-and-setup) |
| `auth.invalid_credentials` | 401 | Wrong user name or password, or a disabled user, all alike | [API](api.md#session-and-server) |
| `auth.too_many_attempts` | 429 | A sign-in or re-authentication waiting, a blocked IP (sign-in only) or a full table; carries `retry_after` | [accounts](accounts.md#failed-sign-ins) |
| `auth.locked` | 429 | A sign-in locked for that name and IP, or a re-authentication locked for that user and IP; carries `retry_after` | [accounts](accounts.md#failed-sign-ins) |
| `auth.busy` | 429 | Password hashing saturated; carries `retry_after` | [security](security.md#sessions-and-authentication) |
| `auth.wrong_password` | 403 | Wrong current password in a re-authenticated action | [accounts](accounts.md#roles-and-re-authentication) |
| `auth.password_change_required` | 403 | A forced password change is pending (1.0) | [accounts](accounts.md#passwords-and-user-names) |
| `token.scope_insufficient` | 403 | A request outside the key's scope (1.0) | [accounts](accounts.md#tokens-and-sessions) |
| `token.session_required` | 403 | Linking an OIDC identity with an API key (1.0) | [oidc](oidc.md#linking-and-unlinking) |
| `token.limit_reached` | 409 | One API key past `api_keys_per_user` | [accounts](accounts.md#tokens-and-sessions) |
| `token.name_too_long` | 400 | Token or key name too long | [API](api.md#conventions) |
| `token.name_invalid` | 400 | A token name empty, or with control or bidirectional override characters | [API](api.md#conventions) |
| `user.name_taken` | 409 | The user name exists, ignoring case | [accounts](accounts.md#passwords-and-user-names) |
| `user.name_too_long` | 400 | User name too long | [API](api.md#conventions) |
| `user.name_invalid` | 400 | A user name empty, or with control or bidirectional override characters | [API](api.md#conventions) |
| `user.password_too_short` | 400 | A new password under the minimum | [accounts](accounts.md#passwords-and-user-names) |
| `user.password_too_long` | 400 | A new password over the maximum | [accounts](accounts.md#passwords-and-user-names) |
| `user.password_unchanged` | 400 | The new password equals the current one | [accounts](accounts.md#passwords-and-user-names) |
| `user.owner_only` | 403 | An admin action by anyone but the owner | [API](api.md#admin) |
| `user.deleting` | 409 | Any action on a user being deleted | [API](api.md#admin) |
| `user.quota_invalid` | 400 | A quota of `0` or less (1.0) | [API](api.md#admin) |
| `user.quota_exceeded` | 507 | An upload over the user's quota (1.0) | [ingest](ingest.md#upload-gates) |
| `asset.empty` | 400 | An upload with `Content-Length: 0` | [ingest](ingest.md#upload-gates) |
| `asset.too_large` | 413 | An upload over `max_upload_size` | [ingest](ingest.md#upload-gates) |
| `asset.upload_stalled` | 408 | An upload body under the minimum progress; its staging file is deleted | [ingest](ingest.md#upload-gates) |
| `asset.hash_mismatch` | 400 | The client's `hash` differs from the computed one | [ingest](ingest.md#upload-request) |
| `asset.unsupported_format` | 415 | A format Kura does not accept | [ingest](ingest.md#formats) |
| `asset.too_many_pixels` | 413 | Decoded dimensions over `max_image_pixels` | [ingest](ingest.md#upload-flow) |
| `asset.too_many_uploads` | 429 | Uploads in progress at `uploads_per_user`, or their declared sizes at twice `max_upload_size` | [ingest](ingest.md#upload-gates) |
| `asset.duplicate` | 409 | The user already has that content; carries `asset_id` | [ingest](ingest.md#duplicates) |
| `asset.duplicate_in_trash` | 409 | The user has that content in the trash; carries `asset_id` | [ingest](ingest.md#duplicates) |
| `asset.filename_too_long` | 400 | File name too long | [API](api.md#conventions) |
| `asset.date_invalid` | 400 | A capture date in another format (1.0) | [API](api.md#assets) |
| `asset.date_out_of_range` | 400 | A capture date outside the allowed range (1.0) | [API](api.md#assets) |
| `asset.description_too_long` | 400 | Description too long (1.0) | [API](api.md#assets) |
| `asset.description_invalid` | 400 | Forbidden characters in a description (1.0) | [API](api.md#assets) |
| `album.name_taken` | 409 | The owner already uses that name; carries `album_id` (1.0) | [data model](data-model.md#albums) |
| `album.name_too_long` | 400 | Album name too long | [API](api.md#conventions) |
| `album.name_invalid` | 400 | An album name empty, or with control or bidirectional override characters | [API](api.md#conventions) |
| `album.not_owner` | 403 | A member renames, deletes, shares, adds to or removes from an album (1.0) | [API](api.md#albums) |
| `album.limit_reached` | 409 | Past the 1000 albums or the 100,000 album entries a user may have | [data model](data-model.md#albums) |
| `link.limit_reached` | 409 | One public link past `public_links_per_user` (1.0) | [sharing](sharing.md#public-links-10) |
| `oidc.already_linked` | 409 | The caller already has a link for that provider (1.0) | [API](api.md#account-and-tokens) |
| `download.busy` | 429 | Another ZIP past `zip_downloads_per_user` (1.0) | [API](api.md#assets) |
| `download.empty` | 400 | A ZIP with nothing to include (1.0) | [API](api.md#assets) |
| `download.too_many_assets` | 400 | A ZIP with too many ids (1.0) | [API](api.md#assets) |
| `search.query_too_long` | 400 | Search query too long (1.0) | [API](api.md#search) |
| `search.query_invalid` | 400 | Forbidden characters in the query (1.0) | [API](api.md#search) |
| `search.invalid_filter` | 400 | A value not valid for its filter, named in `field` (1.0) | [API](api.md#search) |
| `search.invalid_range` | 400 | A lower bound above the upper one (1.0) | [API](api.md#search) |
| `search.empty_filter` | 400 | A search with no filter (1.0) | [API](api.md#search) |
| `integrity.running` | 409 | Starting an integrity check while one runs (1.0) | [API](api.md#admin) |
| `upload.not_found` | 404 | An unknown, expired or someone else's upload session (planned) | [ingest](ingest.md#resumable-uploads-planned) |
| `upload.offset_mismatch` | 409 | A chunk at the wrong offset; carries `offset` (planned) | [ingest](ingest.md#resumable-uploads-planned) |

## Answers without a code

- `401` without a valid token, and `404` for whatever does not exist or the caller cannot see, public links included: neither says more on purpose.
- `405` for a method the route does not have.
- `404` for `POST /api/v1/setup` once a user exists ([accounts](accounts.md#owner-and-setup)), for a malformed id in a path, for an asset a [bulk action](api.md#assets) does not allow, and for an [admin action](api.md#admin) on the owner's own account.
- The worker API (`/internal/v1`) answers with bare statuses: its only client is `codec`, and this table is the public contract ([pipeline](pipeline.md)).
- `421` in [Profile C](security.md#profile-c-plain-http) for a `Host` that matches neither `public_url` nor `lan_url`.
- The OIDC callback answers with redirects whose `error` values are listed in the [API](api.md#session-and-server).
