# Derived images

> Part of the [Kura spec](../spec.md). Related: [pipeline](pipeline.md), [storage](storage.md), [edge](edge.md).

| | Thumb | Preview |
|---|---|---|
| Used for | Grid, albums, search | Full-screen viewer |
| Size | **Short side 400 px**, long side capped at 1920 | **Long side 2048 px** (never upscaled) |
| Default format | **WebP** q80, `smart_subsample` (~46 KB) | **AVIF** q65, fastest encoder preset (~277 KB) |

- The defaults come from measuring real phone photos: the smallest settings that keep every photo at high perceptual quality. AVIF previews came out 32% smaller than WebP and faster to encode; WebP thumbnails decode faster in a grid at the same size.
- Both: rotated according to the EXIF orientation, converted to sRGB, all metadata stripped (so derived files never carry GPS).
- Generation, in one `codec` slot: decode the original once with shrink-on-load, build the preview, then the thumb from the in-memory preview (~0.23 s per photo on the reference hardware).
- Videos: the same two images from one extracted frame: the first keyframe at or after 10% of the duration (the first frame is often black). Seeking to a keyframe is fast, so a video job stays cheap.
- The viewer never goes beyond the preview: zoom stops at its resolution, and the original is only downloaded with the explicit download button ([frontend-grid](frontend-grid.md)).
- **Modular**: format, quality and size are set per derived kind. `codec` encodes through one `Encoder` enum (`Webp`, `Avif`; more can be added), so changing the format is a setting, not a code change. The extension is part of the derived key stored in `contents`, so old and new files coexist until a regeneration job rebuilds them. They become application settings in the admin settings screen (v1); until then the defaults apply.
