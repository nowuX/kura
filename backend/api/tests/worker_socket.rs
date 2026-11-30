//! Binding the worker API's socket. Its umask is the whole process's, so this
//! binary has one test and nothing runs beside it.

use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
};

use api::workers;
use common::id::Id;

#[tokio::test]
async fn the_socket_is_private_and_replaces_only_a_stale_socket() {
    // A socket path holds about 100 bytes, less than a target directory may.
    let id = Id::generate().to_string();
    let path = std::env::temp_dir().join(format!("k-{}.sock", &id[id.len() - 12..]));
    let listener = workers::bind(&path).expect("listen");
    let mode = fs::metadata(&path)
        .expect("the socket")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    drop(listener);
    assert!(fs::exists(&path).expect("stat"), "left by its run");
    drop(workers::bind(&path).expect("listen again"));

    let other = path.with_extension("other");
    fs::write(&other, "not a socket").expect("write");
    let error = workers::bind(&other).expect_err("a file");
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&other).expect("read"), b"not a socket");
    fs::remove_file(&other).expect("remove");

    symlink(&path, &other).expect("link");
    let error = workers::bind(&other).expect_err("a link to a socket");
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    fs::remove_file(&other).expect("remove");
    fs::remove_file(&path).expect("remove");
}
