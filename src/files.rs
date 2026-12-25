//! Helpers for writing files.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};

/// Writes a file such that others either see all of it or nothing, even if the
/// program gets killed. Missing directories are created.
pub fn write_atomically(path: &Path, content: &[u8]) -> Result<()> {
    let write = || {
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        fs::create_dir_all(directory)?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            // temporary files are private by default, use the normal permissions instead
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
        let mut file = builder.prefix(".tmp-").tempfile_in(directory)?;
        file.write_all(content)?;
        file.persist(path)?;
        anyhow::Ok(())
    };
    write().with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn creates_and_replaces_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("some/new/directory/file.txt");
        write_atomically(&path, b"first").unwrap();
        write_atomically(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        let files = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "there should be no temporary files left");
    }

    #[test]
    fn reports_the_path_on_error() {
        let directory = tempfile::tempdir().unwrap();
        let error = write_atomically(directory.path(), b"").unwrap_err();
        assert!(format!("{error:#}").contains("could not write"));
    }
}
