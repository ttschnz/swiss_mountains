//! Writes packages for Anki, which are zip files with a database and all media files.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, Result};
use genanki_rs::{Deck, Package};
use rayon::prelude::*;
use zip::write::{SimpleFileOptions, ZipFileBuilder};
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::file_name;

/// Number of files that are in memory at the same time.
const BATCH_SIZE: usize = 256;

/// Writes a package with the given deck and files.
///
/// The library could also add the files, but one after the other, which takes a third as
/// long as creating them. So it only provides the database here.
pub fn write(deck: Deck, media: &[&Path], target: impl Write + Seek) -> Result<()> {
    let mut package = Cursor::new(vec![]);
    Package::new(vec![deck], vec![])?.write(&mut package)?;
    let mut database = vec![];
    ZipArchive::new(package)?
        .by_name("collection.anki2")?
        .read_to_end(&mut database)?;

    // files are numbered, and their names are in a list
    let names = media
        .iter()
        .enumerate()
        .map(|(index, path)| Ok((index.to_string(), file_name(path)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;

    let mut writer = ZipWriter::new(target);
    let options = SimpleFileOptions::default();
    writer.start_file("collection.anki2", options)?;
    writer.write_all(&database)?;
    writer.start_file("media", options)?;
    writer.write_all(&serde_json::to_vec(&names)?)?;
    for (batch, paths) in media.chunks(BATCH_SIZE).enumerate() {
        let files = paths
            .par_iter()
            .enumerate()
            .map(|(index, path)| {
                let name = (batch * BATCH_SIZE + index).to_string();
                let mut file = ZipFileBuilder::new(name, options.compression_method(method(path)))?;
                let content = fs::read(path).with_context(|| format!("could not read {path:?}"))?;
                file.write_all(&content)?;
                Ok(file.finish()?)
            })
            .collect::<Result<Vec<_>>>()?;
        for file in files {
            writer.add_prepared_file(file)?;
        }
    }
    writer.finish()?;
    Ok(())
}

/// Images are compressed already.
fn method(path: &Path) -> CompressionMethod {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("webp") => CompressionMethod::Stored,
        _ => CompressionMethod::Deflated,
    }
}
