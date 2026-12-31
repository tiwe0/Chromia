//! The V8 startup snapshot on disk, so that only the first process of a build
//! has to make it.

use std::fs::{self, Metadata};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use deno_core::{Extension, v8};

const NAME: &str = "chromia_v8_snapshot_";

/// How long the files of other builds are kept.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A file ends with the checksum of the snapshot before it.
const CHECKSUM_LEN: usize = size_of::<u64>();

/// Where the snapshot of this build is kept, `None` if it is not to be kept.
///
/// `CHROMIA_SNAPSHOT_CACHE` names another directory than the default one, and
/// `CHROMIA_NO_SNAPSHOT_CACHE` switches the cache off.
pub(super) fn path(extensions: &[Extension], heap_limits: (usize, usize)) -> Option<PathBuf> {
    if std::env::var_os("CHROMIA_NO_SNAPSHOT_CACHE").is_some() {
        return None;
    }
    let exe = std::env::current_exe().and_then(fs::metadata).ok()?;
    let build = build_id(&exe, extensions, heap_limits);
    let dir = match std::env::var_os("CHROMIA_SNAPSHOT_CACHE") {
        Some(dir) => PathBuf::from(dir),
        None => private_directory(&std::env::temp_dir())?,
    };
    Some(dir.join(format!("{NAME}{build:016x}.bin")))
}

/// Identifies all that a snapshot depends on.
///
/// Native functions are in it as their places in a table, and V8 does not
/// check that it is the table of this program. The executable does not tell:
/// for the Python and Node packages it is the interpreter, which stays the same
/// when the package is updated.
fn build_id(exe: &Metadata, extensions: &[Extension], heap_limits: (usize, usize)) -> u64 {
    let mut id = DefaultHasher::new();
    (exe.len(), exe.modified().ok(), heap_limits).hash(&mut id);
    (env!("CARGO_PKG_VERSION"), v8::V8::get_version()).hash(&mut id);
    std::env::consts::ARCH.hash(&mut id); // a Mac can run either
    for op in extensions.iter().flat_map(|extension| &*extension.ops) {
        (op.name, op.is_async, op.arg_count).hash(&mut id);
    }
    id.finish()
}

/// The default directory, below `parent`. Whoever can write a snapshot can run
/// code in this process, so on a shared machine only its user may do it.
#[cfg(unix)]
fn private_directory(parent: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    // SAFETY: `geteuid` has no preconditions and always succeeds.
    let user = unsafe { libc::geteuid() };
    let dir = parent.join(format!("chromia-{user}"));
    // Fails if the directory is there already, whoever has made it.
    let _ = fs::DirBuilder::new().mode(0o700).create(&dir);
    let found = fs::symlink_metadata(&dir).ok()?;
    let is_private = found.is_dir() && found.uid() == user && found.mode() & 0o022 == 0;
    if !is_private {
        tracing::warn!(dir = %dir.display(), "others can write here, V8 snapshot not cached");
    }
    is_private.then_some(dir)
}

/// The default directory. The one for temporary files belongs to the user.
#[cfg(not(unix))]
fn private_directory(parent: &Path) -> Option<PathBuf> {
    Some(parent.to_path_buf())
}

fn checksum(snapshot: &[u8]) -> [u8; CHECKSUM_LEN] {
    let mut hasher = DefaultHasher::new();
    hasher.write(snapshot);
    hasher.finish().to_le_bytes()
}

/// Read the snapshot, `None` if there is none or the file is damaged. V8 would
/// end the process if it were given a damaged one.
pub(super) fn load(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = fs::read(path).ok()?;
    let expected = bytes.split_off(bytes.len().checked_sub(CHECKSUM_LEN)?);
    if checksum(&bytes) != *expected {
        tracing::warn!(path = %path.display(), "damaged V8 snapshot, making a new one");
        return None;
    }
    Some(bytes)
}

/// Keep the snapshot for other processes. The file gets its name at the end, so
/// they only ever see a complete one.
pub(super) fn store(path: &Path, snapshot: &[u8]) -> io::Result<()> {
    // Containers that share a directory may well share process numbers too.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let unique = format!("tmp.{}.{}", std::process::id(), now.as_nanos());
    let unfinished = path.with_extension(unique);

    let written = fs::File::create_new(&unfinished).and_then(|mut file| {
        file.write_all(snapshot)?;
        file.write_all(&checksum(snapshot))
    });
    let stored = written.and_then(|()| fs::rename(&unfinished, path));
    if stored.is_err() {
        let _ = fs::remove_file(&unfinished);
    } else if let Some(dir) = path.parent() {
        remove_old(dir);
    }
    stored
}

/// Every build leaves a file, and this is where the next one comes along. A
/// build that is still in use makes its file again.
fn remove_old(dir: &Path) {
    for file in fs::read_dir(dir).into_iter().flatten().flatten() {
        let written = file.metadata().and_then(|found| found.modified());
        let age = written.ok().and_then(|written| written.elapsed().ok());
        if file.file_name().to_string_lossy().starts_with(NAME) && age > Some(KEPT) {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new empty directory, removed at the end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let name = format!("chromia-snapshot-cache-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).expect("create a directory");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_damaged_file_is_not_used() {
        let dir = Scratch::new("damaged");
        let path = dir.0.join("snapshot.bin");
        let snapshot: Vec<u8> = (0..10_000u32).map(|n| n as u8).collect();
        assert_eq!(load(&path), None);

        store(&path, &snapshot).expect("store");
        assert_eq!(load(&path).as_ref(), Some(&snapshot));
        assert_eq!(fs::read_dir(&dir.0).expect("list").count(), 1);

        let whole = fs::read(&path).expect("read");
        let mut flipped = whole.clone();
        flipped[5_000] ^= 1;
        let zeros = vec![0; whole.len()];
        for damaged in [&whole[..9_000], &whole[..3], &flipped, &zeros, &[]] {
            fs::write(&path, damaged).expect("damage the file");
            assert_eq!(load(&path), None, "{} bytes", damaged.len());
        }
    }

    #[test]
    fn old_files_of_other_builds_are_removed() {
        let dir = Scratch::new("old");
        let file = |name: &str, age: Duration| {
            let path = dir.0.join(name);
            let written = std::time::SystemTime::now() - age;
            let file = fs::File::create(&path).expect("create a file");
            file.set_modified(written).expect("set its age");
            path
        };
        let old = file(&format!("{NAME}1.bin"), KEPT * 2);
        let recent = file(&format!("{NAME}2.bin"), KEPT / 2);
        let foreign = file("notes.txt", KEPT * 2);

        let new = dir.0.join(format!("{NAME}3.bin"));
        store(&new, b"snapshot").expect("store");
        assert!(!old.exists());
        assert!(recent.exists() && foreign.exists() && new.exists());
    }

    #[test]
    fn a_failed_store_leaves_nothing_behind() {
        let dir = Scratch::new("failed");
        // A directory with something in it cannot be replaced by a file.
        let taken = dir.0.join("snapshot.bin");
        fs::create_dir_all(taken.join("inside")).expect("create directories");
        assert!(store(&taken, b"snapshot").is_err());
        assert_eq!(fs::read_dir(&dir.0).expect("list").count(), 1);
    }

    #[test]
    fn another_set_of_ops_gets_another_file() {
        let exe = std::env::current_exe().and_then(fs::metadata).expect("exe");
        let all = crate::js_runtime::runtime::extensions();
        let id = |extensions: &[Extension], heap| build_id(&exe, extensions, heap);
        assert_eq!(id(&all, (1, 2)), id(&all, (1, 2)));
        assert_ne!(id(&all, (1, 2)), id(&all[1..], (1, 2)));
        assert_ne!(id(&all, (1, 2)), id(&all, (1, 3)));
    }

    #[cfg(unix)]
    #[test]
    fn the_default_directory_belongs_to_the_user() {
        use std::os::unix::fs::PermissionsExt;

        let parent = Scratch::new("private");
        let dir = private_directory(&parent.0).expect("a new directory");
        let mode = |mode| fs::Permissions::from_mode(mode);
        assert_eq!(
            fs::metadata(&dir).expect("metadata").permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(private_directory(&parent.0), Some(dir.clone()));

        fs::set_permissions(&dir, mode(0o777)).expect("open it to others");
        assert_eq!(private_directory(&parent.0), None);

        fs::remove_dir(&dir).expect("remove");
        std::os::unix::fs::symlink(&parent.0, &dir).expect("link");
        assert_eq!(private_directory(&parent.0), None);
    }
}
