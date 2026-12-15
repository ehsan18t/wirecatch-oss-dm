//! Writing a file so that a crash or a power cut leaves the old one or the new
//! one, never a part of either.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Failure to replace a file, before or after its new name became visible.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceError {
    /// The old name still refers to its original contents, if any.
    #[error(transparent)]
    Unchanged(#[from] io::Error),
    /// The rename succeeded, but flushing its parent directory failed.
    #[error(transparent)]
    Replaced(io::Error),
}

impl From<ReplaceError> for io::Error {
    fn from(error: ReplaceError) -> Self {
        match error {
            ReplaceError::Unchanged(e) | ReplaceError::Replaced(e) => e,
        }
    }
}

/// Writes `bytes` to `name` in `dir`, which is made if missing. The new file is flushed before it
/// replaces the old one; on Unix the directory is flushed afterwards. Blocks on the disk.
pub fn replace(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    replace_with_status(dir, name, bytes).map_err(io::Error::from)
}

/// Like [`replace`], distinguishing a write that failed before publishing from a failed directory
/// flush after the new file was published.
pub fn replace_with_status(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), ReplaceError> {
    std::fs::create_dir_all(dir)?;
    let staged = dir.join(format!("{name}.tmp"));
    fill(File::create(&staged)?, bytes)?;
    rename_into_place(&staged, &dir.join(name))
}

/// Writes `bytes` to a file a person chose at `path`, as [`replace`] does. A link at `path` keeps pointing at the file, which is what gets replaced. On Unix the file keeps its permissions, and a new one is its owner's alone. The file beside it is new, under a name of Wirecatch's own, since a person's folder may hold anything, and it goes again when a step fails. Blocks on the disk.
pub fn replace_chosen(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let (staged, file) = create_staged(&target)?;
    let written = fill(file, bytes);
    #[cfg(unix)]
    let written = written.and_then(|()| keep_access(&target, &staged));
    let written =
        written.and_then(|()| rename_into_place(&staged, &target).map_err(io::Error::from));
    if written.is_err() {
        crate::discard::file(&staged);
    }
    written
}

/// Before the number of a staged file, after the chosen name when it fits.
const CHOSEN_STAGED_SUFFIX: &str = ".wirecatch-tmp-";

/// A new file beside `path`. Made new, so nothing there is written through, a link included.
fn create_staged(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut n = 0u64;
    let mut compact = false;
    loop {
        let suffix = format!("{CHOSEN_STAGED_SUFFIX}{n}");
        // The chosen name may fit but leave no room for a suffix. A shorter name cannot be the target.
        let staged = if compact
            && path
                .file_name()
                .is_some_and(|name| suffix.len() < name.len())
        {
            path.with_file_name(&suffix)
        } else {
            crate::with_suffix(path, &suffix)
        };
        match options.open(&staged) {
            Ok(file) => return Ok((staged, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) if !compact && e.kind() == io::ErrorKind::InvalidFilename => compact = true,
            Err(e) => return Err(e),
        }
    }
}

/// Gives `staged` the permissions of the file it will replace, if there is one.
#[cfg(unix)]
fn keep_access(target: &Path, staged: &Path) -> io::Result<()> {
    match std::fs::metadata(target) {
        Ok(found) => std::fs::set_permissions(staged, found.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn fill(mut file: File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn rename_into_place(staged: &Path, path: &Path) -> Result<(), ReplaceError> {
    std::fs::rename(staged, path)?;
    // The rename reaches the disk with its folder on Unix. Windows has no handle for a folder to flush, and records the rename with the file.
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        File::open(dir)
            .and_then(|folder| folder.sync_all())
            .map_err(ReplaceError::Replaced)?;
    }
    Ok(())
}

/// Windows' `ERROR_SHARING_VIOLATION`.
#[cfg(windows)]
const SHARING_VIOLATION: i32 = 32;

/// Puts what was written to the file at `path` on the disk, however it got there: a program that wrote it may have left it in memory. A file another program holds without sharing its writing (a scanner, on Windows) cannot be flushed from here, which is no failure. Blocks on the file system.
///
/// # Errors
///
/// When the file cannot be opened or flushed.
pub fn flush(path: &Path) -> io::Result<()> {
    // Write access: Windows refuses to flush a read-only handle.
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(file) => file.sync_all(),
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wirecatch_test_support::private_dir;

    #[test]
    fn a_missing_file_cannot_be_flushed() {
        let dir = private_dir("flush-missing").unwrap();
        assert!(flush(&dir.path().join("missing")).is_err());
        let there = dir.path().join("there");
        std::fs::write(&there, b"x").unwrap();
        flush(&there).unwrap();
    }

    #[test]
    fn a_chosen_file_is_replaced_and_nothing_stays_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chosen.json");
        let neighbour = dir.path().join("chosen.json.tmp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(&neighbour, b"theirs").unwrap();
        replace_chosen(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&neighbour).unwrap(), b"theirs");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_long_chosen_name_can_be_saved_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{}.json", "資料".repeat(40)));
        let taken = dir.path().join(".wirecatch-tmp-0");
        std::fs::write(&taken, b"theirs").unwrap();
        for bytes in [b"[1]", b"[2]"] {
            replace_chosen(&path, bytes).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(std::fs::read(&taken).unwrap(), b"theirs");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn a_file_already_under_the_staged_name_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chosen.json");
        let taken = dir.path().join("chosen.json.wirecatch-tmp-0");
        std::fs::write(&taken, b"theirs").unwrap();
        replace_chosen(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read(&taken).unwrap(), b"theirs");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_keeps_pointing_at_the_file_that_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("chosen.json");
        std::fs::write(&real, b"old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_chosen(&link, b"new").unwrap();
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
        assert_eq!(std::fs::read_link(&link).unwrap(), real);
        assert_eq!(std::fs::read(link).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_under_the_staged_name_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, b"theirs").unwrap();
        let path = dir.path().join("chosen.json");
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("chosen.json.wirecatch-tmp-0"))
            .unwrap();
        replace_chosen(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"theirs");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_file_keeps_its_permissions_and_a_new_one_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chosen.json");
        replace_chosen(&path, b"first").unwrap();
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        replace_chosen(&path, b"second").unwrap();
        assert_eq!(mode(&path), 0o640);
    }

    #[test]
    fn a_failed_replace_of_a_chosen_file_leaves_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a folder");
        std::fs::create_dir(&path).unwrap();
        replace_chosen(&path, b"new").unwrap_err();
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_flush_error_does_not_undo_the_published_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        replace(dir.path(), "kept", b"old").unwrap();
        let permissions = dir.path().metadata().unwrap().permissions();
        // Write and traverse allow the rename, but not opening the directory to flush it.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o300)).unwrap();
        let can_open = File::open(dir.path()).is_ok(); // A privileged test runner can still open it.
        let result = replace_with_status(dir.path(), "kept", b"new");
        std::fs::set_permissions(dir.path(), permissions).unwrap();
        if can_open {
            result.unwrap();
        } else {
            assert!(
                matches!(result, Err(ReplaceError::Replaced(_))),
                "{result:?}"
            );
        }
        assert_eq!(std::fs::read(dir.path().join("kept")).unwrap(), b"new");
    }

    #[test]
    fn a_failed_replace_leaves_the_file_as_it_was() {
        let dir = private_dir("whole-file-fail").unwrap();
        replace(dir.path(), "kept", b"old").unwrap();
        // The file a new copy is written to first cannot be made.
        std::fs::create_dir(dir.path().join("kept.tmp")).unwrap();
        assert!(matches!(
            replace_with_status(dir.path(), "kept", b"new"),
            Err(ReplaceError::Unchanged(_))
        ));
        assert_eq!(std::fs::read(dir.path().join("kept")).unwrap(), b"old");
    }
}
