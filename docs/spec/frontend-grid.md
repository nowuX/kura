# Frontend: grid, upload and viewer

> Part of the [Kura spec](../spec.md). Related: [frontend](frontend.md), [frontend-screens](frontend-screens.md), [api](api.md).

The photo grid every grid screen uses (timeline, favorites, recent, archive, trash, album), uploads and the viewer. Technologies and navigation are in [frontend](frontend.md).

**Timeline API**: two bucket endpoints with one filter serve every grid view (timeline, favorites, archive, recent, trash, album), so there is a single grid component ([API](api.md#timeline)).

**Timeline layout** (the Immich-style grid):
- Months are the loading unit (time buckets); inside a month, photos are grouped by day under a localized header ("Tue, Sep 22").
- Justified rows: every thumbnail keeps its aspect ratio, never cropped, and each row's height is adjusted so the row fills the width exactly. The last row of a group is not stretched.
- Day groups flow inline: when consecutive days are small, several of them share one row, each with its own header, instead of starting a new row per day.
- Videos show their duration and a play badge on the thumbnail.
- Assets still processing show a "processing" placeholder until the SSE event brings their thumbnail; failed ones keep a generic placeholder ([ingest](ingest.md)).
- Every grid is ordered newest first ([API](api.md#timeline)).
- Selection actions (favorite, archive, trash, restore, add to or remove from an album) go through one bulk request ([API](api.md#assets)). "Download" appears only when a single asset is selected; downloading several as a ZIP is v1.
- **Touch**: a long press selects an asset and enters selection mode, where each tap adds or removes one. The viewer uses PhotoSwipe's own gestures: swipe to change photo, pinch to zoom, swipe down to close.
- **Selection**: Shift selects a range. If the range spans months not loaded yet, the web loads them first. A selection above the bulk limit is sent in batches of 1000, so it is no longer all or nothing across batches.
- **Keyboard (MVP)**: in a grid, arrows move a visible focus, `Enter` opens the viewer, `Space` selects or deselects the focused asset, `Esc` clears the selection and `Delete` moves the selection to the trash, so the grid works without a mouse. In the viewer, arrows move between assets, `Esc` closes it and `Delete` moves the asset to the trash and goes to the next one. Moving to the trash never asks for confirmation: the trash is the undo. In the trash itself, `Delete` means delete permanently and confirms with the count, like its button.
- Density zoom (v1): pinch on touch screens, Ctrl + wheel or a slider on desktop changes the target row height, so more or fewer photos fit per row. The largest row height is capped so 400 px thumbnails stay sharp on high-density screens; the exact default and cap are set by measuring when the timeline is built.

**Upload**:
- From the upload button or by dropping files on any grid except the trash, where an upload would not show. On an album page both add the files to that album (`album=<id>`, [ingest](ingest.md#ingest)); duplicates are added too and the panel shows them as "already present (added to album)"; one in the trash is not added and shows as "in the trash" with its restore button. The target album is fixed when the files are queued, so leaving the album page mid-upload does not change it.
- Before uploading, files above `max_upload_size` (from `GET /api/v1/server`) are skipped.
- No hashing in the browser: it would need WASM and read every file twice. A duplicate is reported by its `409`.
- A panel shows each file's state with its progress: uploaded, already present, in the trash (with a restore button, using the `asset_id` from the `409`), unsupported, too large, or failed (with a retry button).
- Leaving the page during an upload asks for confirmation (`beforeunload`).
- The default concurrency is set by measuring.

**Viewer** (PhotoSwipe):
- Shows the preview only. Zoom goes up to the preview's resolution and never loads the original: the original is downloaded only with the explicit download button.
- Each asset has its own route, so "back" closes the viewer and a link opens it directly. Opened from a link, the web learns from the asset detail which month of that view to load, so the arrows work ([API](api.md#assets)).
- Actions: favorite, archive or unarchive, add to album, move to trash and download. From the trash, only restore and delete permanently (see Trash in [frontend-screens](frontend-screens.md)).
- An asset still processing shows its ThumbHash with a "processing" note; a failed one shows the generic placeholder and the download button.
- Videos are a custom slide with a native `<video>` playing the original (Range), with the preview as its poster while it loads. If the browser cannot play the codec (for example HEVC in Chrome or Firefox on Linux), the slide says so and offers the download instead of a black player.
- Info panel (v1): date, file name, dimensions, file size, and camera, lens and exposure when present.
