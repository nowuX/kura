//! The database must live on a local filesystem: SQLite's locking and WAL are
//! not reliable over a network filesystem and can corrupt it.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Kernel filesystems that are network shares, by their `statfs` magic number.
const NETWORK_MAGICS: [(u32, &str); 10] = [
    (0x6969, "nfs"),
    (0x517B, "smb"),
    (0xFE53_4D42, "smb2"),
    (0xFF53_4D42, "cifs"),
    (0x5346_414F, "afs"),
    (0x6B41_4653, "afs"),
    (0x7375_7245, "coda"),
    (0x564C, "ncp"),
    (0x00C3_6400, "ceph"),
    (0x0102_1997, "9p"),
];
/// FUSE: local or remote, told apart by its subtype in the mount table.
const FUSE_MAGIC: u32 = 0x6573_5546;
/// FUSE filesystems that reach the network.
const NETWORK_FUSE: [&str; 8] = [
    "fuse.sshfs",
    "fuse.rclone",
    "fuse.s3fs",
    "fuse.gcsfuse",
    "fuse.glusterfs",
    "fuse.ceph-fuse",
    "fuse.smbnetfs",
    "fuse.curlftpfs",
];

/// Why the database folder was refused.
#[derive(Debug, thiserror::Error)]
pub enum LocalDiskError {
    #[error(
        "{} is on a network filesystem ({kind}); the database must be on a local disk",
        path.display()
    )]
    Network { path: PathBuf, kind: String },
    #[error("cannot check the filesystem of {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// Refuses `folder` when it is on a network filesystem, naming the path and
/// the type it detected.
///
/// # Errors
///
/// [`LocalDiskError::Network`], or [`LocalDiskError::Io`] when `statfs` fails.
pub fn check(folder: &Path) -> Result<(), LocalDiskError> {
    let stat = rustix::fs::statfs(folder).map_err(|error| LocalDiskError::Io {
        path: folder.to_owned(),
        source: error.into(),
    })?;
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "statfs magic numbers are 32-bit values held in a wider C long"
    )]
    let magic = stat.f_type as u32;
    let fuse_type = || {
        let canonical = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
        fs::read_to_string("/proc/self/mountinfo")
            .ok()
            .and_then(|table| filesystem_type(&table, &canonical))
    };
    match network_kind(magic, fuse_type) {
        Some(kind) => Err(LocalDiskError::Network {
            path: folder.to_owned(),
            kind,
        }),
        None => Ok(()),
    }
}

/// The network filesystem `magic` stands for, if any; for FUSE, the subtype
/// from the mount table decides.
fn network_kind(magic: u32, fuse_type: impl FnOnce() -> Option<String>) -> Option<String> {
    if let Some((_, name)) = NETWORK_MAGICS.iter().find(|(m, _)| *m == magic) {
        return Some((*name).to_owned());
    }
    if magic == FUSE_MAGIC {
        return fuse_type().filter(|kind| NETWORK_FUSE.contains(&kind.as_str()));
    }
    None
}

/// The filesystem type of the mount holding `path`, from `/proc/self/mountinfo`:
/// the longest mount point that contains it.
fn filesystem_type(mountinfo: &str, path: &Path) -> Option<String> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            let mount_point = unescape(fields.get(4)?);
            let separator = fields.iter().position(|field| *field == "-")?;
            let kind = fields.get(separator + 1)?;
            Some((mount_point, (*kind).to_owned()))
        })
        .filter(|(mount_point, _)| path.starts_with(mount_point))
        .max_by_key(|(mount_point, _)| mount_point.len())
        .map(|(_, kind)| kind)
}

/// Mount points escape spaces and the like as `\NNN` octal.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let octal = (bytes[index] == b'\\')
            .then(|| bytes.get(index + 1..index + 4))
            .flatten()
            .filter(|digits| digits.iter().all(|b| matches!(b, b'0'..=b'7')))
            .and_then(|digits| {
                digits.iter().try_fold(0_u8, |value, digit| {
                    value.checked_mul(8)?.checked_add(digit - b'0')
                })
            });
        match (bytes[index], octal) {
            (b'\\', Some(byte)) => {
                out.push(byte);
                index += 4;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
40 22 0:35 / /mnt/nas rw,relatime shared:20 - nfs4 nas:/export rw
41 22 0:36 / /mnt/my\\040photos rw shared:21 - fuse.sshfs host:/photos rw
42 22 0:37 / /mnt/pool rw shared:22 - fuse.mergerfs pool rw
";

    #[test]
    fn the_longest_mount_point_decides() {
        let kind = |path: &str| filesystem_type(MOUNTINFO, Path::new(path));
        assert_eq!(kind("/data/db").as_deref(), Some("ext4"));
        assert_eq!(kind("/mnt/nas/kura/db").as_deref(), Some("nfs4"));
        assert_eq!(kind("/mnt/my photos/db").as_deref(), Some("fuse.sshfs"));
        assert_eq!(
            kind("/mnt/nasty/db").as_deref(),
            Some("ext4"),
            "not /mnt/nas"
        );
    }

    #[test]
    fn network_filesystems_are_named() {
        assert_eq!(network_kind(0x6969, || None).as_deref(), Some("nfs"));
        assert_eq!(network_kind(0xFF53_4D42, || None).as_deref(), Some("cifs"));
        assert_eq!(network_kind(0xEF53, || None), None, "ext4");
        let sshfs = || Some("fuse.sshfs".to_owned());
        assert_eq!(
            network_kind(FUSE_MAGIC, sshfs).as_deref(),
            Some("fuse.sshfs")
        );
        let mergerfs = || Some("fuse.mergerfs".to_owned());
        assert_eq!(
            network_kind(FUSE_MAGIC, mergerfs),
            None,
            "a local FUSE pool"
        );
    }

    #[test]
    fn a_local_folder_passes_and_a_missing_one_is_an_error() {
        assert!(check(&std::env::temp_dir()).is_ok());
        let missing = check(Path::new("/nonexistent/kura/db"));
        assert!(
            matches!(missing, Err(LocalDiskError::Io { .. })),
            "{missing:?}"
        );
    }

    #[test]
    fn the_last_of_stacked_mounts_wins() {
        let table = "\
22 1 259:2 / / rw - ext4 /dev/sda1 rw
30 22 0:40 / /data rw - ext4 /dev/sdb1 rw
31 30 0:41 / /data rw - nfs4 nas:/data rw
";
        assert_eq!(
            filesystem_type(table, Path::new("/data/db")).as_deref(),
            Some("nfs4")
        );
    }

    #[test]
    fn only_real_octal_escapes_are_decoded() {
        assert_eq!(unescape("a\\040b"), "a b");
        assert_eq!(unescape("a\\+12b"), "a\\+12b");
        assert_eq!(unescape("a\\08b"), "a\\08b");
        assert_eq!(unescape("trailing\\"), "trailing\\");
        assert_eq!(unescape("a\\777"), "a\\777", "over a byte");
    }
}
