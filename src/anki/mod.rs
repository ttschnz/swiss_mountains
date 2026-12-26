//! Creation of decks for [Anki](https://apps.ankiweb.net).

mod package;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use genanki_rs::{Deck, Field, Model, Note, Template};

use crate::files::{create_atomically, fingerprint, write_atomically};
use crate::peaks::{Peak, RegionType};
use crate::viewer;

/// Identifies the note type. Anki can not merge note types with different fields, so this
/// has to change if any field is added, removed or renamed. But then all notes that were
/// imported before stay as they are, and lose the connection to newer versions of the
/// deck. The templates and styles can be changed at any time. But after importing a newer
/// deck, AnkiDroid (2.25) uses the new templates together with the old styles until it gets
/// restarted. So the viewer has to work with both.
const MODEL_ID: i64 = 1_766_707_200_531;

/// A mountain with everything that is needed to show it.
pub struct Card<'a> {
    pub peak: &'a Peak,
    /// Html code for the question.
    pub view: String,
    /// Html code for the map on the answer. Empty if there is none.
    pub map: String,
    /// Files which are used in the view and the map.
    pub media: Vec<PathBuf>,
}

/// Creates a file which can be imported into Anki. The viewer will be stored in the given
/// directory.
pub fn create_deck(name: &str, cards: &[Card], target: &Path, directory: &Path) -> Result<()> {
    // Files that start with an underscore are used by templates. When importing a deck,
    // they are ignored if there already is one with the same name, so new versions of the
    // viewer need a new name.
    let viewer = directory.join(format!(
        "_swiss_mountains_{:016x}.js",
        fingerprint(viewer::SCRIPT)
    ));
    write_atomically(&viewer, viewer::SCRIPT.as_bytes())?;

    let model = create_model(file_name(&viewer)?);
    let mut deck = Deck::new(
        // Fixed for each name. All decks having the same one would confuse Anki when
        // several of them are in the same package.
        (1 << 40 | fingerprint(name) >> 24) as i64,
        name,
        "Swiss mountains in 3D. Data: © swisstopo, and abroad © CNES, Spot Image, swisstopo, NPOC",
    );
    for card in cards {
        deck.add_note(create_note(card, &model)?);
    }

    let media: Vec<&Path> = cards
        .iter()
        .flat_map(|card| &card.media)
        .chain([&viewer])
        .map(PathBuf::as_path)
        .collect();
    create_atomically(target, |file| package::write(deck, &media, file))
}

fn create_model(viewer: &str) -> Model {
    let fields = [
        "Name",
        "Other names",
        "Elevation",
        "Region",
        // Not displayed yet, but allow to find out what is around the mountain.
        "Easting",
        "Northing",
        "View",
        "Map",
    ];
    Model::new_with_options(
        MODEL_ID,
        "Swiss Mountains",
        fields.map(Field::new).to_vec(),
        vec![Template::new("Mountain")
            .qfmt(&include_str!("front.html").replace("VIEWER_SCRIPT", viewer))
            .afmt(include_str!("back.html"))],
        Some(include_str!("card.css")),
        None,
        None,
        None,
        None,
    )
}

fn create_note(card: &Card, model: &Model) -> Result<Note> {
    let peak = card.peak;
    let regions = |region_type| peak.regions(region_type).collect::<Vec<_>>().join(", ");
    let mut region = regions(RegionType::Hoheitsgebiet);
    let canton = regions(RegionType::Kantonsgebiet);
    if !canton.is_empty() {
        region = format!("{region} ({canton})");
    }
    let note = Note::new(
        model.clone(),
        vec![
            &escape(peak.name),
            &escape(&peak.other_names.join(", ")),
            &peak.altitude.to_string(),
            &escape(&region),
            &peak.easting.to_string(),
            &peak.northing.to_string(),
            &card.view,
            &card.map,
        ],
    )?;
    // Notes with the same id are updated when importing a deck again, instead of adding
    // them a second time. This keeps the learning progress.
    Ok(note.guid(peak.uuid))
}

/// The html code to include files. The first one has to be a picture.
///
/// Anki only knows about files that are used in certain tags. A `source` that is not part
/// of a video is ignored by browsers, but makes sure that the file is included when
/// exporting a deck, and not reported as unused.
pub fn view(picture: &Path, terrain: Option<&Path>) -> Result<String> {
    let mut view = format!(r#"<img src="{}">"#, file_name(picture)?);
    if let Some(terrain) = terrain {
        view += &format!(r#"<source src="{}">"#, file_name(terrain)?);
    }
    Ok(view)
}

fn file_name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("invalid name {path:?}"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::peaks;
    use rusqlite::Connection;
    use serde_json::Value;
    use std::collections::{HashMap, HashSet};
    use std::fs::{self, File};
    use std::io;
    use zip::ZipArchive;

    /// The content of a package.
    struct Contents {
        /// Name and content of all media files.
        media: HashMap<String, Vec<u8>>,
        /// Guid and fields of all notes.
        notes: Vec<(String, Vec<String>)>,
        deck: Value,
        model: Value,
    }

    fn read(package: &Path) -> Contents {
        let directory = tempfile::tempdir().unwrap();
        let mut archive = ZipArchive::new(File::open(package).unwrap()).unwrap();
        let mut extract = |name: &str| {
            let path = directory.path().join(name);
            let mut file = File::create(&path).unwrap();
            io::copy(&mut archive.by_name(name).unwrap(), &mut file).unwrap();
            path
        };
        let names = fs::read_to_string(extract("media")).unwrap();
        let names: HashMap<String, String> = serde_json::from_str(&names).unwrap();
        let media = names
            .into_iter()
            .map(|(number, name)| (name, fs::read(extract(&number)).unwrap()))
            .collect();

        let database = Connection::open(extract("collection.anki2")).unwrap();
        let notes = database
            .prepare("SELECT guid, flds FROM notes ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
            .unwrap()
            .map(|note| note.unwrap())
            .map(|(guid, fields)| (guid, fields.split('\x1f').map(String::from).collect()))
            .collect();
        // one of each comes from the library
        let last_of = |column: &str, name: &str| {
            let query = format!("SELECT {column} FROM col");
            let json: String = database.query_row(&query, [], |row| row.get(0)).unwrap();
            let entries: HashMap<String, Value> = serde_json::from_str(&json).unwrap();
            entries
                .into_values()
                .find(|entry| entry["name"].as_str().unwrap().starts_with(name))
                .unwrap()
        };
        Contents {
            media,
            notes,
            deck: last_of("decks", "Mountains"),
            model: last_of("models", "Swiss Mountains"),
        }
    }

    fn peak(name: &str) -> &'static Peak {
        peaks::all().iter().find(|peak| peak.name == name).unwrap()
    }

    #[test]
    fn deck_contains_everything() {
        let directory = tempfile::tempdir().unwrap();
        let cards: Vec<Card> = ["Matterhorn", "Piz Kesch"]
            .map(|name| {
                let picture = directory.path().join(format!("{name}.webp"));
                let terrain = directory.path().join(format!("{name}.js"));
                let map = directory.path().join(format!("{name}_map.webp"));
                fs::write(&picture, format!("picture of {name}")).unwrap();
                fs::write(&terrain, format!("terrain of {name}")).unwrap();
                fs::write(&map, format!("map of {name}")).unwrap();
                Card {
                    peak: peak(name),
                    view: view(&picture, Some(&terrain)).unwrap(),
                    map: view(&map, None).unwrap(),
                    media: vec![picture, terrain, map],
                }
            })
            .into();
        let target = directory.path().join("deck.apkg");
        create_deck("Mountains::Test", &cards, &target, directory.path()).unwrap();
        let contents = read(&target);

        assert_eq!(contents.deck["name"], "Mountains::Test");
        assert_eq!(contents.media.len(), 7);
        assert_eq!(contents.media["Matterhorn.js"], b"terrain of Matterhorn");
        assert_eq!(contents.media["Matterhorn_map.webp"], b"map of Matterhorn");

        let (guid, fields) = &contents.notes[0];
        assert_eq!(guid, cards[0].peak.uuid);
        assert_eq!(
            fields,
            &[
                "Matterhorn",
                "Mont Cervin, Monte Cervino",
                "4478",
                "Zermatt (Valais)",
                "2617049",
                "1091673",
                r#"<img src="Matterhorn.webp"><source src="Matterhorn.js">"#,
                r#"<img src="Matterhorn_map.webp">"#
            ]
        );
        assert_eq!(contents.notes[1].1[1], "Piz d'Es-cha");

        // the template refers to the viewer that is included
        let (viewer, script) = contents
            .media
            .iter()
            .find(|(name, _)| name.starts_with('_'))
            .unwrap();
        assert_eq!(script, viewer::SCRIPT.as_bytes());
        let template = &contents.model["tmpls"][0];
        let question = template["qfmt"].as_str().unwrap();
        assert!(question.contains(&format!(r#"<script src="{viewer}">"#)));
        assert_eq!(contents.model["id"], MODEL_ID.to_string());
        assert_eq!(contents.model["flds"].as_array().unwrap().len(), 8);
        // all fields in the templates exist
        for side in ["qfmt", "afmt"] {
            for tag in template[side].as_str().unwrap().split("{{").skip(1) {
                let field = tag.split_once("}}").unwrap().0;
                let field = field.trim_start_matches(['#', '/']);
                let fields = contents.model["flds"].as_array().unwrap();
                assert!(
                    field == "FrontSide" || fields.iter().any(|f| f["name"] == field),
                    "{field}"
                );
            }
        }
    }

    #[test]
    fn decks_have_different_ids() {
        let directory = tempfile::tempdir().unwrap();
        let picture = directory.path().join("picture.webp");
        fs::write(&picture, "").unwrap();
        let mut ids = HashSet::new();
        for name in ["Mountains::Bern", "Mountains::Uri", "Mountains::Bern"] {
            let card = Card {
                peak: peak("Titlis"),
                view: view(&picture, None).unwrap(),
                map: String::new(),
                media: vec![picture.clone()],
            };
            let target = directory.path().join("deck.apkg");
            create_deck(name, &[card], &target, directory.path()).unwrap();
            let id = read(&target).deck["id"].as_i64().unwrap();
            // larger numbers can not be represented in javascript
            assert!((1..1 << 53).contains(&id));
            ids.insert(id);
        }
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn names_are_escaped() {
        assert_eq!(escape("a <b> & c"), "a &lt;b&gt; &amp; c");
        assert!(view(Path::new("/"), None).is_err());
    }
}
