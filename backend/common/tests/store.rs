//! The `Store` facade on a real temporary folder.

use std::{
    io,
    path::{Path, PathBuf},
};

use bytes::Bytes;
use common::{
    id::Id,
    storage::{DerivedKind, Key, PortableName, Store, StoreError, stored_file_name},
};
use futures_util::{StreamExt, stream};
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;

/// A temporary data folder, removed on drop.
struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("kura-store-test-{}", Id::generate()));
        std::fs::create_dir_all(&path).expect("create the root");
        Self(path)
    }

    fn store(&self) -> Store {
        Store::new(self.0.clone())
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.0.join(key.as_str())
    }

    fn staging_is_empty(&self) -> bool {
        std::fs::read_dir(self.0.join("staging")).map_or(true, |mut dir| dir.next().is_none())
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn body(chunks: &[&'static [u8]]) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> {
    stream::iter(
        chunks
            .iter()
            .map(|c| Ok(Bytes::from_static(c)))
            .collect::<Vec<_>>(),
    )
}

async fn staged(store: &Store, content: &'static [u8]) -> Key {
    store
        .write_staging(Id::generate(), body(&[content]))
        .await
        .expect("staging write")
}

fn photo_key(name: &str) -> Key {
    photo_key_with_suffix(name, 0)
}

fn photo_key_with_suffix(name: &str, n: u32) -> Key {
    let user = Id::from_bytes([7; 16]);
    PortableName::new(name, Id::generate()).library_key(user, jiff::civil::date(2026, 11, 17), n)
}

#[tokio::test]
async fn staging_writes_the_whole_body() {
    let root = Root::new();
    let store = root.store();
    let key = store
        .write_staging(Id::generate(), body(&[b"hello ", b"world"]))
        .await
        .expect("staging write");
    assert!(key.as_str().starts_with("staging/"), "{key}");
    assert_eq!(
        std::fs::read(root.file(&key)).expect("read"),
        b"hello world"
    );
}

#[tokio::test]
async fn a_failing_body_leaves_no_staging_file() {
    let root = Root::new();
    let store = root.store();
    let failing = stream::iter(vec![
        Ok(Bytes::from_static(b"part")),
        Err(io::Error::other("connection reset")),
    ]);
    let result = store.write_staging(Id::generate(), failing).await;
    assert!(matches!(result, Err(StoreError::Io(_))), "{result:?}");
    assert!(root.staging_is_empty(), "the partial file must be gone");
}

#[tokio::test]
async fn a_dropped_upload_leaves_no_staging_file() {
    let root = Root::new();
    let store = std::sync::Arc::new(root.store());
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, io::Error>>(1);
    let body = stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    });
    let id = Id::generate();
    let task = tokio::spawn({
        let store = std::sync::Arc::clone(&store);
        async move { store.write_staging(id, body).await }
    });
    // Send more than the 256 KiB staging write buffer so bytes flush to disk
    // while the upload stream stays open.
    let first_chunk = vec![b'x'; 256 * 1024 + 1];
    sender
        .send(Ok(Bytes::from(first_chunk)))
        .await
        .expect("send");
    let path = root.0.join(format!("staging/{id}"));
    while std::fs::metadata(&path).map_or(true, |m| m.len() < 256 * 1024) {
        tokio::task::yield_now().await;
    }
    task.abort();
    let _ = task.await;
    assert!(!path.exists(), "the staging file must be deleted on drop");
}

#[tokio::test]
async fn commit_moves_the_file_and_creates_its_folders() {
    let root = Root::new();
    let store = root.store();
    let staging = staged(&store, b"photo bytes").await;
    let key = photo_key("IMG_0001.jpg");
    store.commit(&staging, &key).await.expect("commit");
    assert_eq!(
        std::fs::read(root.file(&key)).expect("read"),
        b"photo bytes"
    );
    assert!(!root.file(&staging).exists(), "staging file removed");
}

#[tokio::test]
async fn commit_never_overwrites_and_keeps_the_staging_file_for_a_retry() {
    let root = Root::new();
    let store = root.store();
    let first = staged(&store, b"first").await;
    let key = photo_key("IMG_0001.jpg");
    store.commit(&first, &key).await.expect("first commit");

    let second = staged(&store, b"second").await;
    let result = store.commit(&second, &key).await;
    assert!(
        matches!(result, Err(StoreError::KeyExists(_))),
        "{result:?}"
    );
    assert!(root.file(&second).exists(), "kept for the retry");
    assert_eq!(std::fs::read(root.file(&key)).expect("read"), b"first");

    let retry = photo_key_with_suffix("IMG_0001.jpg", 1);
    store
        .commit(&second, &retry)
        .await
        .expect("retry with a suffix");
    assert_eq!(std::fs::read(root.file(&retry)).expect("read"), b"second");
}

#[tokio::test]
async fn names_that_differ_only_in_case_clash() {
    let root = Root::new();
    let store = root.store();
    let first = staged(&store, b"a").await;
    store
        .commit(&first, &photo_key("IMG_0001.jpg"))
        .await
        .expect("first commit");
    let second = staged(&store, b"b").await;
    let result = store.commit(&second, &photo_key("img_0001.JPG")).await;
    assert!(
        matches!(result, Err(StoreError::KeyExists(_))),
        "{result:?}"
    );
    let third = staged(&store, b"c").await;
    let result = store.commit(&third, &photo_key("ÑANDÚ.jpg")).await;
    assert!(result.is_ok(), "{result:?}");
    let fourth = staged(&store, b"d").await;
    let result = store.commit(&fourth, &photo_key("ñandú.jpg")).await;
    assert!(
        matches!(result, Err(StoreError::KeyExists(_))),
        "non-ASCII case: {result:?}"
    );
}

#[tokio::test]
async fn derived_files_are_named_by_their_own_hash() {
    let root = Root::new();
    let store = root.store();
    let bytes = Bytes::from_static(b"a thumbnail");
    let key = store
        .put_derived(DerivedKind::Thumb, "webp", bytes.clone())
        .await
        .expect("put derived");
    let hash = blake3::hash(&bytes).to_hex().to_string();
    assert_eq!(
        key.as_str(),
        format!("derived/thumbs/{}/{hash}.webp", &hash[..2])
    );
    assert_eq!(
        std::fs::read(root.file(&key)).expect("read"),
        b"a thumbnail"
    );

    let again = store
        .put_derived(DerivedKind::Thumb, "webp", bytes)
        .await
        .expect("the same bytes again succeed");
    assert_eq!(again, key);
    assert!(root.staging_is_empty(), "temporary files removed");
}

#[tokio::test]
async fn derived_files_only_take_known_encoder_extensions() {
    let root = Root::new();
    let store = root.store();
    for extension in ["html", "svg", "jpg", "", "webp/../../x"] {
        let result = store
            .put_derived(DerivedKind::Preview, extension, Bytes::from_static(b"x"))
            .await;
        assert!(
            matches!(result, Err(StoreError::UnknownExtension(_))),
            "{extension:?}"
        );
    }
    let preview = store
        .put_derived(DerivedKind::Preview, "avif", Bytes::from_static(b"p"))
        .await
        .expect("avif preview");
    assert!(
        preview.as_str().starts_with("derived/previews/"),
        "{preview}"
    );
}

#[tokio::test]
async fn serve_answers_range_requests() {
    let root = Root::new();
    let store = root.store();
    let staging = staged(&store, b"0123456789").await;
    let key = photo_key("clip.mp4");
    store.commit(&staging, &key).await.expect("commit");

    let request = Request::builder()
        .header(header::RANGE, "bytes=2-5")
        .body(())
        .expect("request");
    let response = store.serve(&key, request).await.expect("serve");
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    let content = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    assert_eq!(&content[..], b"2345");

    let missing = store
        .serve(&photo_key("missing.jpg"), Request::new(()))
        .await;
    assert!(
        matches!(&missing, Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound),
        "{:?}",
        missing.err()
    );
}

#[tokio::test]
async fn local_file_is_the_real_path() {
    let root = Root::new();
    let store = root.store();
    let key = photo_key("a.jpg");
    assert_eq!(store.local_file(&key), root.file(&key));
}

#[tokio::test]
async fn delete_counts_a_missing_file_as_deleted() {
    let root = Root::new();
    let store = root.store();
    let staging = staged(&store, b"x").await;
    store.delete(&staging).await.expect("delete");
    assert!(!root.file(&staging).exists());
    store
        .delete(&staging)
        .await
        .expect("deleting again is fine");
}

#[tokio::test]
async fn list_walks_regular_files_without_following_links() {
    let root = Root::new();
    let store = root.store();
    let a = staged(&store, b"a").await;
    let b = staged(&store, b"b").await;
    let photo = photo_key("p.jpg");
    let c = staged(&store, b"c").await;
    store.commit(&c, &photo).await.expect("commit");
    std::os::unix::fs::symlink("/etc", root.0.join("library/link")).expect("symlink");

    let mut staging: Vec<Key> = collect(&store, "staging").await;
    staging.sort();
    let mut expected = vec![a, b];
    expected.sort();
    assert_eq!(staging, expected);
    assert_eq!(collect(&store, "library").await, vec![photo]);
    assert!(
        collect(&store, "exports").await.is_empty(),
        "missing prefix"
    );
}

async fn collect(store: &Store, prefix: &str) -> Vec<Key> {
    store
        .list(prefix)
        .map(|key| key.expect("list entry"))
        .collect()
        .await
}

#[test]
fn library_keys_from_a_client_name() {
    let key = photo_key(&stored_file_name("../Fiesta: día 1.JPG"));
    assert!(
        key.as_str()
            .ends_with("/2026/2026-11-17/_Fiesta_ día 1.JPG"),
        "{key}"
    );
    assert!(Key::parse(key.as_str()).is_ok(), "a built key parses back");
}

#[tokio::test]
async fn a_failed_commit_deletes_the_staging_file() {
    let root = Root::new();
    let store = root.store();
    // A regular file where the user's folder should be.
    std::fs::create_dir_all(root.0.join("library")).expect("library");
    std::fs::write(
        root.0.join(format!("library/{}", Id::from_bytes([7; 16]))),
        b"x",
    )
    .expect("blocking file");
    let staging = staged(&store, b"photo").await;
    let result = store.commit(&staging, &photo_key("a.jpg")).await;
    assert!(matches!(result, Err(StoreError::Io(_))), "{result:?}");
    assert!(!root.file(&staging).exists(), "staging file removed");
}

#[tokio::test]
async fn concurrent_commits_to_one_name_let_exactly_one_win() {
    let root = Root::new();
    let store = std::sync::Arc::new(root.store());
    let mut tasks = Vec::new();
    for (index, name) in ["IMG.jpg", "img.JPG", "Img.jpg", "IMG.jpg"]
        .into_iter()
        .enumerate()
    {
        let store = std::sync::Arc::clone(&store);
        let content: &'static [u8] = [&b"0"[..], b"1", b"2", b"3"][index];
        tasks.push(tokio::spawn(async move {
            let staging = staged(&store, content).await;
            store.commit(&staging, &photo_key(name)).await
        }));
    }
    let mut won = 0;
    for task in tasks {
        match task.await.expect("task") {
            Ok(()) => won += 1,
            Err(StoreError::KeyExists(_)) => {}
            Err(error) => panic!("unexpected {error}"),
        }
    }
    assert_eq!(won, 1, "one name, ignoring case, one file");
}

#[tokio::test]
async fn commit_unique_takes_base_name_without_clash() {
    let root = Root::new();
    let store = root.store();

    let first = staged(&store, b"first").await;
    let first_chosen = store
        .commit_unique(&first, |suffix| photo_key_with_suffix("IMG.jpg", suffix))
        .await
        .expect("commit first into new folder");
    assert_eq!(
        first_chosen,
        photo_key("IMG.jpg"),
        "uses base name in new folder"
    );
    assert_eq!(
        std::fs::read(root.file(&first_chosen)).expect("read"),
        b"first",
        "first file holds first payload"
    );
    assert!(!root.file(&first).exists(), "first staging file removed");

    let other = staged(&store, b"other").await;
    let other_chosen = store
        .commit_unique(&other, |suffix| photo_key_with_suffix("OTHER.jpg", suffix))
        .await
        .expect("commit unrelated name into populated folder");
    assert_eq!(
        other_chosen,
        photo_key("OTHER.jpg"),
        "uses base name when folder has no clash"
    );
    assert_eq!(
        std::fs::read(root.file(&other_chosen)).expect("read"),
        b"other",
        "other file holds second payload"
    );
    assert!(!root.file(&other).exists(), "other staging file removed");
}

#[tokio::test]
async fn commit_unique_picks_the_first_free_suffix_ignoring_case() {
    let root = Root::new();
    let store = std::sync::Arc::new(root.store());

    let first = staged(&store, b"first").await;
    store
        .commit(&first, &photo_key("IMG.jpg"))
        .await
        .expect("commit base");
    let second = staged(&store, b"second").await;
    store
        .commit(&second, &photo_key_with_suffix("img.JPG", 1))
        .await
        .expect("commit suffix 1");

    let third = staged(&store, b"third").await;
    let chosen = store
        .commit_unique(&third, |suffix| photo_key_with_suffix("IMG.jpg", suffix))
        .await
        .expect("commit unique");
    assert_eq!(
        chosen,
        photo_key_with_suffix("IMG.jpg", 2),
        "skips taken case variants in a single scan"
    );
    assert_eq!(
        std::fs::read(root.file(&chosen)).expect("read"),
        b"third",
        "chosen file holds third payload"
    );
    assert!(!root.file(&third).exists(), "staging file removed");

    let mut tasks = Vec::new();
    for payload in [&b"c0"[..], b"c1", b"c2", b"c3"] {
        let store = std::sync::Arc::clone(&store);
        tasks.push(tokio::spawn(async move {
            let staging = staged(&store, payload).await;
            store
                .commit_unique(&staging, |suffix| photo_key_with_suffix("IMG.jpg", suffix))
                .await
        }));
    }
    let mut keys = Vec::new();
    for task in tasks {
        keys.push(task.await.expect("task").expect("unique key"));
    }
    keys.sort();
    keys.dedup();
    assert_eq!(
        keys.len(),
        4,
        "all concurrent unique commits succeed distinctly"
    );
}

#[tokio::test]
async fn list_refuses_prefixes_outside_the_layout() {
    let root = Root::new();
    let store = root.store();
    for prefix in [
        "/etc",
        "..",
        "../",
        "db",
        "",
        "library/../..",
        "staging/./x",
    ] {
        let items: Vec<Result<Key, StoreError>> = store.list(prefix).collect().await;
        assert!(
            matches!(items.as_slice(), [Err(StoreError::InvalidPrefix(_))]),
            "{prefix:?}: {items:?}"
        );
    }
}

#[tokio::test]
async fn list_does_not_follow_a_linked_prefix() {
    let root = Root::new();
    let store = root.store();
    std::os::unix::fs::symlink("/etc", root.0.join("exports")).expect("symlink");
    assert_eq!(collect(&store, "exports").await, Vec::<Key>::new());
    assert_eq!(collect(&store, "exports/").await, Vec::<Key>::new());
}

#[test]
fn keys_from_outside_are_checked() {
    assert!(Key::parse("library/../db/kura.sqlite").is_err());
    assert!(Path::new(Key::parse("staging/x").expect("valid").as_str()).is_relative());
}

/// An original in `library/` and where a backup puts it.
async fn original(root: &Root, name: &str, content: &'static [u8]) -> (Key, Key) {
    let store = root.store();
    let key = photo_key(name);
    let staging = staged(&store, content).await;
    store.commit(&staging, &key).await.expect("commit");
    let dest = format!("exports/user-2026-11-17/library/2026/2026-11-17/{name}");
    (key, Key::parse(dest).expect("a key"))
}

#[tokio::test]
async fn export_links_originals_and_reports_the_missing_ones() {
    use std::os::unix::fs::MetadataExt;

    let root = Root::new();
    let store = root.store();
    let (first, first_dest) = original(&root, "a.jpg", b"first").await;
    let (second, second_dest) = original(&root, "b.jpg", b"second").await;
    let missing = photo_key("missing.jpg");
    let missing_dest = Key::parse("exports/user-2026-11-17/library/x/missing.jpg").expect("key");
    let links = vec![
        (first.clone(), first_dest.clone()),
        (missing.clone(), missing_dest.clone()),
        (second.clone(), second_dest.clone()),
    ];
    // Again, as a backup cut short does: the links there count as done.
    for _ in 0..2 {
        let not_found = store.export(links.clone()).await.expect("export");
        assert_eq!(not_found, std::slice::from_ref(&missing));
    }
    let inode = |key: &Key| std::fs::metadata(root.file(key)).expect("a file").ino();
    assert_eq!(inode(&first), inode(&first_dest), "no copy");
    assert!(!root.file(&missing_dest).exists());

    store.delete(&second).await.expect("delete the original");
    let kept = std::fs::read(root.file(&second_dest)).expect("the backup's");
    assert_eq!(kept, b"second", "it outlives the original");
}

#[tokio::test]
async fn export_never_overwrites_another_file() {
    let root = Root::new();
    let store = root.store();
    let (key, dest) = original(&root, "a.jpg", b"original").await;
    let file = root.file(&dest);
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("create it");
    std::fs::write(&file, b"another file").expect("write it");
    let result = store.export(vec![(key, dest.clone())]).await;
    assert!(
        matches!(&result, Err(StoreError::KeyExists(taken)) if *taken == dest),
        "{result:?}"
    );
    assert_eq!(std::fs::read(file).expect("read"), b"another file");
}

#[tokio::test]
#[should_panic(expected = "export writes exports keys")]
async fn export_links_only_into_a_backup() {
    let root = Root::new();
    let (key, _) = original(&root, "a.jpg", b"original").await;
    let _ = root.store().export(vec![(key, photo_key("b.jpg"))]).await;
}

#[tokio::test]
async fn commit_writes_a_backups_record_once() {
    let root = Root::new();
    let store = root.store();
    let key = Key::parse("exports/user-2026-11-17/user.json").expect("key");
    let staging = staged(&store, b"first").await;
    store.commit(&staging, &key).await.expect("commit");
    let staging = staged(&store, b"second").await;
    let result = store.commit(&staging, &key).await;
    assert!(
        matches!(result, Err(StoreError::KeyExists(_))),
        "{result:?}"
    );
    assert_eq!(std::fs::read(root.file(&key)).expect("read"), b"first");
}
