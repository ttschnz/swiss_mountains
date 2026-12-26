//! Helpers for writing files and naming them.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};

/// Creates or replaces a file such that others either see all of it or nothing, even if
/// the program gets killed. Missing directories are created.
pub fn create_atomically(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let create = || {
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
        write(file.as_file_mut())?;
        file.persist(path)?;
        anyhow::Ok(())
    };
    create().with_context(|| format!("could not write {}", path.display()))
}

/// See [create_atomically].
pub fn write_atomically(path: &Path, content: &[u8]) -> Result<()> {
    create_atomically(path, |file| Ok(file.write_all(content)?))
}

/// A number that depends on the content, and never changes for the same content. This is
/// the FNV-1a hash.
pub fn fingerprint(content: impl AsRef<[u8]>) -> u64 {
    content
        .as_ref()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// Replaces everything in a name that could cause problems in file names or urls.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.to_lowercase().chars() {
        match character {
            'a'..='z' | '0'..='9' => slug.push(character),
            'ä' => slug.push_str("ae"),
            'ö' => slug.push_str("oe"),
            'ü' => slug.push_str("ue"),
            'à' | 'á' | 'â' => slug.push('a'),
            'ç' => slug.push('c'),
            'è' | 'é' | 'ê' | 'ë' => slug.push('e'),
            'ì' | 'í' | 'î' | 'ï' => slug.push('i'),
            'ò' | 'ó' | 'ô' => slug.push('o'),
            'ù' | 'ú' | 'û' => slug.push('u'),
            _ if slug.is_empty() || slug.ends_with('-') => {}
            _ => slug.push('-'),
        }
    }
    slug.trim_end_matches('-').to_string()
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
        let files = || fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files(), 1, "there should be no temporary files left");

        let result = create_atomically(&path, |file| {
            file.write_all(b"incomplete")?;
            anyhow::bail!("something went wrong")
        });
        assert!(format!("{:#}", result.unwrap_err()).contains("something went wrong"));
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(files(), 1);
    }

    #[test]
    fn reports_the_path_on_error() {
        let directory = tempfile::tempdir().unwrap();
        let error = write_atomically(directory.path(), b"").unwrap_err();
        assert!(format!("{error:#}").contains("could not write"));
    }

    #[test]
    fn fingerprints_are_stable() {
        assert_eq!(fingerprint(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fingerprint("foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn slugs_are_safe() {
        assert_eq!(slug("Piz d'Es-cha"), "piz-d-es-cha");
        assert_eq!(slug("Mönch"), "moench");
        assert_eq!(slug("Dent d'Hérens"), "dent-d-herens");
        assert_eq!(slug("../P. Üsser/ "), "p-uesser");
        for peak in crate::peaks::all() {
            let slug = slug(peak.name);
            assert!(!slug.is_empty(), "{}", peak.name);
            assert!(slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        }
    }
}
