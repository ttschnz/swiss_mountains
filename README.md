# SwissMountains

Creates [Anki](https://apps.ankiweb.net) decks to learn the names of Swiss mountains. The
cards show the actual terrain in 3D, made from the height model
[swissALTI3D](https://opendata.swiss/de/dataset/swissalti3d) and the aerial images
[SWISSIMAGE](https://opendata.swiss/de/dataset/swissimage-10-cm-digitale-orthophotomosaik-der-schweiz)
of swisstopo. The names come from
[swissNAMES3D](https://opendata.swiss/en/dataset/swissnames3d-geografische-namen-der-landesvermessung).
The answer also shows where the mountain is on the
[national map](https://opendata.swiss/en/dataset/landeskarte-1-500000).

![Example: the mountain Niesen, turning](docs/assets/Niesen.webp)

## Sample deck
[![Download Anki Deck](https://img.shields.io/badge/Download%20Deck-.apkg-success?style=for-the-badge&logo=anki&logoColor=white)](https://github.com/ttschnz/swiss_mountains/raw/main/docs/assets/Mountains.apkg)

## Cards
A red dot hovers above the mountain in question, whose name is blurred. Click on the name to
check if you know it. This also reveals the most important peaks around it, like on the answer.

The mountain turns slowly by itself. Swipe over it, or drag it with the mouse, to see it from
another side:

- **sideways** to turn it
- **down** to look at it from higher up, e.g. if there is another mountain in front of it
- **up** to look at it from lower down, where it stands out against the sky

The answer continues with the same view. The compass in the corner shows where north is. The sun
is in the direction it had when the aerial images were taken, but lower.

Gestures of the app take effect as well. AnkiDroid does not have any unless you enable them,
but in AnkiMobile, swiping sideways opens the tools or the list of decks. This can be turned
off [in its settings](https://docs.ankiweb.net/ankimobile/preferences#swipes).

## Usage
```bash
# all peaks of a canton
swiss_mountains_rs --region Bern

# all peaks of a municipality
swiss_mountains_rs --region Grindelwald --region-type hoheitsgebiet

# leave out minor peaks
swiss_mountains_rs --region Bern --kind alpiner-gipfel --kind hauptgipfel

# only show what would be selected
swiss_mountains_rs --region Bern --name horn --list

# certain peaks, by name or by coordinates
swiss_mountains_rs --name Matterhorn --name "Dent Blanche"
swiss_mountains_rs --peak_x 2617049 --peak_y 1091673
```

This creates a file like `mountains_Bern.apkg`, which can be imported into Anki. See
`--help` for all options.

Importing a newer version of a deck updates the existing cards and keeps the learning
progress. AnkiDroid has to be restarted after that, as it uses the old styles until then.
*Tools → Check Media* in Anki finds the pictures that are not needed anymore.

Downloaded data is kept in `cache`, and the files for the cards in `renders`. Both can be
deleted at any time.

### Formats

| `--format` | per mountain | |
|---|---|---|
| `viewer` (default) | 0.9 MB | The card contains the terrain, which is drawn while looking at it. Where that is not possible, there is a picture. |
| `webp` | 5 MB | An animated image. Works without scripts and WebGL. |

`viewer` was tested with Anki 26.09 on Linux, and with AnkiDroid 2.25 on a Pixel 6a.
AnkiMobile has not been tested, but it allows scripts as well, so it should work there too.
If not, the picture is shown instead.
[docs/performance.md](docs/performance.md) compares more formats, and shows how much power
this needs on a phone.

## Building
All that is needed is [Rust](https://rustup.rs) and a C compiler.
```bash
cargo build --release
```
With nix, `nix-shell` provides everything.

With Docker, set the directory for all files and what to create in `docker-compose.yaml`:
```bash
docker compose run --rm --build swiss_mountains --region Bern
```

## Development
The documentation at the top of [src/lib.rs](src/lib.rs) explains how everything fits
together.
```bash
cargo test                          # some tests need node.js, and are skipped without it
node --test tests/viewer.test.mjs   # tests the cards in a browser, needs Chromium
```

Files in `renders` are used again as long as the options and the version in `Cargo.toml` are
the same. Delete them after changing how they are created.

The peaks, their regions, the available tiles and the surroundings are condensed to small
files in `data/`. To update them, replace the files in `data/raw` with newer versions as
described in [examples/update_data.rs](examples/update_data.rs). They are not downloaded when
cloning the repository. To get them, run
```bash
git lfs pull --include "data/raw/*" --exclude ""
```

## Timeline
- [x] Optimize for speed
  - [x] speed up python
  - [x] Oxidize (rewrite in rust)
  - [x] Find out what takes so long ([docs/performance.md](docs/performance.md))
- [x] Export to anki-flashcards
- [x] Dockerize
- [ ] web-api
- [x] fix table locks
- [x] Documentation, inline comments
- [ ] Ideas for the cards: [docs/ROADMAP.md](docs/ROADMAP.md)

## Data
© [swisstopo](https://www.swisstopo.admin.ch). The decks contain data of swissALTI3D,
swissALTIRegio, SWISSIMAGE, swissNAMES3D, swissBOUNDARIES3D and the national map 1:500'000,
which can be [used freely](https://www.swisstopo.admin.ch/en/terms-of-use-free-geodata-and-geoservices)
as long as the source is mentioned. The images of the neighbouring countries are
© CNES, Spot Image, swisstopo, NPOC.
