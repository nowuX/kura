# Storage layer and layout

> Part of the [Kura spec](../spec.md). Related: [ingest](ingest.md), [data-model](data-model.md), [derived-images](derived-images.md).

## Storage layer

All code addresses files by **key** (`library/nowu/2026/2026-11-17/IMG_0001.jpg`), never by filesystem path. The DB and job messages store keys. A thin facade in `common` exposes only the operations Kura needs:

```rust
enum Store {
    Local(LocalStore), // plain tokio::fs
    // S3(object_store::aws::AmazonS3) is added with the S3 backend (planned)
}

impl Store {
    /// Streams an upload into `staging/<uuid>`, then fsyncs it.
    async fn write_staging(&self, id: Uuid, body: impl Stream<Item = Bytes>) -> Result<Key>;
    /// staging -> final key, failing if the key exists. Never overwrites.
    async fn commit(&self, staging: &Key, key: &Key) -> Result<()>;
    /// Writes a derived file under the BLAKE3 of its bytes and returns its key.
    /// An existing key counts as success (same bytes, same key).
    async fn put_derived(&self, kind: DerivedKind, ext: &str, bytes: Bytes) -> Result<Key>;
    /// Puts an original into a deleted user's backup under `exports/`.
    /// Fails if the destination exists. Never overwrites.
    async fn export(&self, key: &Key, dest: &Key) -> Result<()>;
    /// A local file for tools that need a path (libvips, ffmpeg).
    async fn local_file(&self, key: &Key) -> Result<LocalFile>;
    /// HTTP response with Range/ETag support.
    async fn serve(&self, key: &Key, req: &Request) -> Response;
    async fn delete(&self, key: &Key) -> Result<()>;
    fn list(&self, prefix: &str) -> BoxStream<'_, Result<Key>>;
}
```

- The facade only offers write-once operations: no overwrite, no append, no partial writes.
- Existence checks go to the DB, not to the store (on S3 each check would be a network round trip).
- Read-only rules: `ro` mounts for `Local` (per-service credentials once `S3` exists).

**`LocalStore`** is about a hundred lines over `tokio::fs`, with no storage crate:
- `commit`: `hard_link(staging, key)` then `remove_file(staging)`. The link fails with `EEXIST` if the key is taken, so a commit can never overwrite. Measured at **~0.3 ms, same inode, zero copy** (512 MiB file, NVMe). Parent folders are created first; on any error the staging file is deleted.
- `staging/` lives **inside the store root** and must be on the same filesystem as `library/` (hard links do not cross filesystems).
- `put_derived`: writes `derived/.tmp/<uuid>`, fsyncs it, computes its BLAKE3, hard-links it to `derived/<kind>/<h[0..2]>/<h>.<ext>` (`EEXIST` = success) and removes the temp file. The temp folder sits inside `derived/` so the link never leaves that mount. On start, `codec` deletes `derived/.tmp/` files older than a day (not all of them, since several `codec` instances may share the folder in the future).
- **Mounts.** `link()` fails with `EXDEV` across two mount points even when both are the same filesystem, so every link stays inside one mount:
  - `api` mounts the whole `/data` read-write: `staging/` → `library/` links stay inside it.
  - `codec` mounts `/data/library` read-only and `/data/derived` read-write: `derived/.tmp/` → `derived/…` links stay inside the second one.
- `export`: `hard_link(key, dest)`, instant and with no extra space; `exports/` sits in `api`'s `/data` mount, so the link never leaves it. On S3 it would be a server-side copy.
- `local_file`: `root.join(key)`, the real path, no copy.
- `serve`: tower-http `ServeFile` on that path, which handles Range at plain `tokio::fs` speed (~6 GB/s). Its own `ETag` is derived from size and modification time (tower-http 0.7), not from the content, so media routes set the `ETag` themselves (see [deployment](deployment.md)).
- Why not [`object_store`](https://crates.io/crates/object_store) for the local backend: Kura only needs its `rename_if_not_exists` (the two calls above), and `serve` and `local_file` had to bypass it anyway (its stream reads 8 KiB chunks at ~1.4 GB/s). It added 44 crates and 11 s of clean build (55 → 99 crates, 21 → 32 s on an axum stand-in for `api`). It comes in with the S3 backend, behind the facade, so callers do not change.

**Backend selection**
- The storage backend is chosen **once, when the instance is initialized**: `local` or `s3`. They cannot be combined.
- `local` can later be extended with **storage extensions** (planned): extra folders outside the upload folder, mounted `:ro` and indexed in place.
- There is no migration between backends for now. On first start `api` records the backend in the DB and refuses to start if the configuration later says otherwise.

**Cargo feature** (with the S3 backend)
- `common` gets `s3 = ["dep:object_store", "object_store/aws"]`, forwarded by the binaries that touch storage (`s3 = ["common/s3"]`). Off by default.
- Measured: `object_store` with `aws` takes the stand-in to 140 crates, 7.92 MiB and 105 s of clean build, mostly from compiling `aws-lc-rs` (C code). Using `ring` instead is worth evaluating then.

**Pending for the S3 backend** (not part of the MVP)
- Instance setup and credentials: endpoint, bucket, region, access key, secret, path-style addressing, plain HTTP for LAN servers, and separate credentials per service (`api` read-write, `codec` read `library/` and write `derived/`, `ai` read `derived/`).
- Where `staging/` and `derived/` live in S3 mode.
- How `commit` behaves: on S3, `rename_if_not_exists` is a server-side conditional copy plus delete, which needs conditional-copy support from the S3 server.
- How `api` reads the capture date from a staging object (range read of the first bytes vs. temp download).

## Layout

```
/data
├── library/<user>/<YYYY>/<YYYY-MM-DD>/<filename>.<ext>   # immutable originals
├── staging/                                              # in-flight uploads (same filesystem as library/)
├── derived/thumbs/<h[0..2]>/<h>.<ext>                    # regenerable; <h> = BLAKE3 of the derived file itself; format per derived-images.md
├── derived/previews/<h[0..2]>/<h>.<ext>
├── derived/.tmp/                                         # in-flight derived files (same mount as derived/)
├── exports/<label>-<date>[_<n>]/                         # backups of deleted users: library/ hard links + user.json (data-model.md)
└── db/kura.sqlite
```

- The layout is fixed, not configurable (a template is planned).
- `<user>` is the user's *storage label*: derived from the user name with the same portable-name rules as filenames (below), with a `_<n>` suffix if it clashes with another label (case-insensitive). It is fixed once the user is created and never changes. A deleted user's label stays reserved until the purge has removed their files, so a new user with the same name never shares that folder while it still has files.
- On a name clash: `<filename>_<n>.<ext>`. Two concurrent uploads resolving the same key are settled by `commit`: the second one gets `EEXIST` and retries with the next suffix. The clash check ignores case, so a copy of the library on a case-insensitive filesystem (Windows, macOS) never merges two files.
- **Filenames.** The name the client sends (web on any OS, CLI, future Android app) is first normalized to Unicode **NFC**. macOS may send decomposed names (NFD) where `ó` is two code points, while Windows, Linux, Android and the web normally use NFC. All of them display NFC correctly, and APFS treats both forms as the same name.
  - The normalized name is stored verbatim in the DB. It is what the UI shows and what downloads use (`Content-Disposition` with `filename*=UTF-8''…`).
  - The key uses a portable copy, so the library folder can be copied, backed up or shared over SMB to any OS: path separators, `..`, control characters and `\ : * ? " < > |` become `_`; trailing dots and spaces are removed; Windows reserved names (`CON`, `NUL`, `COM1`…) get a `_` suffix; the name is cut to 255 bytes at a character boundary, keeping the extension. Case is preserved.
