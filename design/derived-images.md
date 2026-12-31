# Derived images

> Part of the [Kura spec](README.md). Related: [pipeline](pipeline.md), [storage](storage.md), [edge](edge.md).

| | Thumb | Preview |
|---|---|---|
| Used for | Grid, albums, search | Full-screen viewer |
| Size | **Short side 400 px**, long side capped at 1920 (never upscaled, so never larger than the preview it is built from) | **Long side 2048 px** (never upscaled) |
| Format | **WebP** q80, `smart_subsample` (~46 KB) | **AVIF** q65, fastest encoder preset (~277 KB) |

- These values come from measuring real phone photos: the smallest settings that keep every photo at high perceptual quality. AVIF previews came out 32% smaller than WebP and faster to encode; WebP thumbnails decode faster in a grid at the same size.
- Both: rotated according to the EXIF orientation (HEIF and AVIF (1.0) by their own crop, rotation and mirroring instead, which libheif applies as it decodes), converted to sRGB (libvips is built with `lcms2`, checked in the tests; a missing or invalid ICC profile is treated as sRGB instead of failing the job, and so is a HEIF or AVIF (1.0) that gives its color only as `nclx` codes, HDR ones included), all metadata stripped (so derived files never carry GPS).
- Generation, in one `codec` slot: decode the original once with shrink-on-load, build the preview, then the thumb from the in-memory preview (~0.23 s per photo on the reference hardware).
- Videos: the same two images from one extracted frame: the first keyframe at or after 10% of the duration (the first frame is often black), or the first frame when there is none there (short clips, unknown duration). Seeking to a keyframe is fast, so a video job stays cheap. The frame comes from the track whose geometry ingest stored (the first enabled video track, else the first one; ffmpeg picks it by its track ID, or takes the first video stream when that track's header cannot be read), never ffmpeg's own choice of the largest stream, and is rotated by that track's display matrix, so it matches the display size stored at ingest.
- The viewer never goes beyond the preview: zoom only enlarges it ([how far](frontend-grid.md)), and the original is only downloaded with the explicit download button ([frontend-grid](frontend-grid.md)).
- **Modular**: format, quality and size are set per derived kind. `codec` encodes through one `Encoder` enum (`Webp`, `Avif`; more can be added). The extension is part of the derived key stored in `contents`, so old and new files coexist until a regeneration job rebuilds them.
- **Fixed by the release, not settings**: there is no settings screen or `kura.toml` key for them ([configuration](configuration.md#fixed-on-purpose)). A release that improves them applies to new uploads, and "Reprocess everything" (owner, jobs panel) rebuilds existing files: URLs carry `v`, so neither browsers nor `edge` ever show a stale file, and each old file is deleted after the usual reference check ([deletion](deletion.md#trash-and-purge)), so disk use never doubles.
- The result size caps, `codec`'s job deadline and its memory limit are measured with these values ([pipeline](pipeline.md)).
