# Storage layer and layout

> Part of the [Kura spec](README.md). Related: [ingest](ingest.md), [data-model](data-model.md), [derived-images](derived-images.md).

## Storage layer

All code addresses files by **key** (`library/01936f5e-8c2a-7b3e-9f41-5d2c8a7e1b04/2026/2026-11-17/IMG_0001.jpg`), never by filesystem path. The DB and job messages store keys. A thin facade in `common` exposes only the operations Kura needs:

```rust
/// The local disk, with no storage crate. It becomes an enum when the S3
/// backend (planned) adds a second implementation; callers do not change.
struct Store {
    root: PathBuf,
}

impl Store {
    /// Streams an upload into `staging/<uuid>`, then fsyncs it.
    async fn write_staging(&self, id: Uuid, body: impl Stream<Item = Bytes>) -> Result<Key>;
    /// staging -> final key in `library/` or `exports/` (a backup's `user.json`), failing if the key exists. Never overwrites.
    async fn commit(&self, staging: &Key, key: &Key) -> Result<()>;
    /// staging -> first free library key from `key_with_suffix`, ignoring case. Never overwrites.
    async fn commit_unique(&self, staging: &Key, key_with_suffix: impl FnMut(u32) -> Key) -> Result<Key>;
    /// Writes a derived file under the BLAKE3 of its bytes and returns its key.
    /// Called only by `api`, with the bytes a worker sent in its result.
    /// An existing key counts as success (same bytes, same key).
    async fn put_derived(&self, kind: DerivedKind, ext: &str, bytes: Bytes) -> Result<Key>;
    /// Puts originals into a deleted user's backup under `exports/`, a batch of
    /// (key, destination) at a time, and returns those missing from the disk.
    /// An existing link to the same file counts as done (a resumed backup);
    /// any other existing file fails. Never overwrites.
    async fn export(&self, links: Vec<(Key, Key)>) -> Result<Vec<Key>>;
    /// A local file for tools that need a path (libvips, ffmpeg).
    async fn local_file(&self, key: &Key) -> Result<LocalFile>;
    /// HTTP response with Range support (media routes set their own `ETag`).
    async fn serve(&self, key: &Key, req: &Request) -> Response;
    async fn delete(&self, key: &Key) -> Result<()>;
    fn list(&self, prefix: &str) -> BoxStream<'_, Result<Key>>;
}
```

- The facade only offers write-once operations on `library/`, `derived/` and `exports/`: no overwrite, no append, no partial writes. `staging/` is the exception: resumable uploads (planned) append chunks to a session's staging file and truncate it back after an interrupted chunk, through the facade like every other write ([ingest](ingest.md#resumable-uploads-planned)).
- Existence checks go to the DB, not to the store (on S3 each check would be a network round trip).
- Read-only rules: `ro` mounts (per-service credentials once S3 exists).

**`Store`** works on the local disk directly, with no storage crate (`tokio::fs`, and `std::fs` on a blocking thread for the steps of a commit):
- `commit`: `hard_link(staging, key)` then `remove_file(staging)`. The link fails with `EEXIST` if the key is taken, so a commit can never overwrite. Measured at **~0.3 ms, same inode, zero copy** (512 MiB file, NVMe). Parent folders are created first. On `EEXIST` the staging file stays, so the caller retries with the next name; on any other error it is deleted. After the link, `api` fsyncs the key's folder, and the parent of every folder it created, before inserting the row, so a power cut can never keep the row and lose the file's name. `commit_unique` links the staging file to the first of `key_with_suffix(0)`, `(1)`, … that is free ignoring case, checking and linking under `Store`'s commit lock, so two uploads never take the same name; it fsyncs the same way, and on any error the staging file is deleted.
- `staging/` lives **inside the store root** and must be on the same filesystem as `library/` (hard links do not cross filesystems).
- `put_derived`: writes the bytes to `staging/<uuid>`, fsyncs it, computes its BLAKE3, hard-links it to `derived/<kind>/<h[0..2]>/<h>.<ext>` (`EEXIST` = success), fsyncs that folder when the link is new, and removes the temp file. The link and the commit that references it happen while `api` holds the writer connection, like a purge's deletes ([deletion](deletion.md#trash-and-purge)). Only `api` writes `derived/`, so the files it serves are always regular files it wrote itself, never something a worker placed there.
- **Mounts.** `link()` fails with `EXDEV` across two mount points even when both are the same filesystem, so every link stays inside one mount:
  - `api` mounts the whole `/data` read-write: `staging/` → `library/` and `staging/` → `derived/` links stay inside it.
  - `codec` mounts only `/data/library`, read-only. It writes nothing to the disk.
- `export`: `hard_link(key, dest)` for each pair, instant and with no extra space; `EEXIST` on a link to the same inode counts as done, so a backup cut by a restart resumes; a missing original is skipped and returned. It then fsyncs once each folder it linked into, and those above it, so a power cut after the purge cannot lose the links; `exports/` sits in `api`'s `/data` mount, so the link never leaves it. On S3 it would be a server-side copy.
- `local_file`: `root.join(key)`, the real path, no copy.
- `serve`: tower-http `ServeFile` on that path, which handles Range at plain `tokio::fs` speed (~6 GB/s). Its own `ETag` is derived from size and modification time (tower-http 0.7), not from the content, so media routes set the `ETag` themselves (see [media](media.md)).
- Why not [`object_store`](https://crates.io/crates/object_store) for the local backend: Kura only needs its `rename_if_not_exists` (the two calls above), and `serve` and `local_file` had to bypass it anyway (its stream reads 8 KiB chunks at ~1.4 GB/s). It added 44 crates and 11 s of clean build (55 → 99 crates, 21 → 32 s on an axum stand-in for `api`). It comes in with the S3 backend, behind the facade, so callers do not change.

**Cargo feature** (with the S3 backend)
- `common` gets `s3 = ["dep:object_store", "object_store/aws"]`, forwarded by the binaries that touch storage (`s3 = ["common/s3"]`). Off by default.
- Measured: `object_store` with `aws` takes the stand-in to 140 crates, 7.92 MiB and 105 s of clean build, mostly from compiling `aws-lc-rs` (C code). Using `ring` instead is worth evaluating then.

**Pending for the S3 backend** (planned)
- Choosing the backend once, when the instance is initialized (`local` or `s3`, never combined, no migration between them): `api` records it in the DB on first start and refuses to start if the configuration later says otherwise.
- Instance setup and credentials: endpoint, bucket, region, access key, secret, path-style addressing, plain HTTP for LAN servers, and separate credentials per service (`api` read-write, `codec` read `library/` only).
- Where `staging/` and `derived/` live in S3 mode.
- How `commit` and `commit_unique` behave: on S3, `rename_if_not_exists` is a server-side conditional copy plus delete, which needs conditional-copy support from the S3 server, and `commit_unique` falls back to retrying conditional copy per suffix without a local folder scan.
- How `api` reads the capture date from a staging object (range read of the first bytes vs. temp download).
- Where resumable uploads put their chunks: a local staging file committed at the end, or an S3 multipart upload.

## Layout

```
/data
├── library/<user id>/<YYYY>/<YYYY-MM-DD>/<filename>.<ext> # immutable originals
├── staging/                                              # in-flight uploads and derived files (same filesystem as library/ and derived/)
├── derived/thumbs/<h[0..2]>/<h>.<ext>                    # regenerable; <h> = BLAKE3 of the derived file itself; format per derived-images.md
├── derived/previews/<h[0..2]>/<h>.<ext>
├── exports/<user id>-<date>/                             # backups of deleted users: library/ hard links + user.json (deletion.md)
└── db/
    ├── kura.sqlite
    └── backups/                                          # migration snapshots, the last three (data-model.md), and kura-latest.sqlite (maintenance.md)
```

- The layout is fixed, not configurable (a template is planned).
- `<user id>` is the user's UUIDv7. User names never appear in paths; the DB maps each folder to its user. So a name needs no portability rules, two users' folders can never clash, and a new user never shares a deleted user's folder, whatever their names.
- On a name clash: `<filename>_<n>.<ext>`. Two concurrent uploads resolving the same key are settled by `commit_unique`: the second one takes the next free suffix. The clash check ignores case, so a copy of the library on a case-insensitive filesystem (Windows, macOS) never merges two files.
- **Filenames.** The name the client sends (web on any OS, CLI, future Android app) is first normalized to Unicode **NFC**. macOS may send decomposed names (NFD) where `ó` is two code points, while Windows, Linux, Android and the web normally use NFC. All of them display NFC correctly, and APFS treats both forms as the same name.
  - The normalized name is stored in the DB as is, except that control characters (C0 and C1, including `ESC`, `CR` and `LF`) and bidirectional override characters (U+202A–U+202E, U+2066–U+2069) become `_`, so the upload never fails over an odd name. Otherwise a name carrying terminal escape sequences would reach a terminal through `kura-cli`'s output. It is what the UI shows and what downloads use (`Content-Disposition` with `filename*=UTF-8''…`).
  - The key uses a portable copy, so the library folder can be copied, backed up or shared over SMB to any OS: path separators, `..`, control characters and `\ : * ? " < > |` become `_`; leading dots and trailing dots and spaces are removed, so no key is a hidden file; Windows reserved names (`CON`, `NUL`, `COM1`…) get a `_` suffix; the name is cut to 255 bytes at a character boundary, keeping the extension. Case is preserved. If nothing is left of the name (for example `...`), the asset's UUIDv7 is used instead, and a name that was only an extension (`.jpg`) becomes `<uuidv7>.jpg`.
