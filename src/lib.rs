//! Creates [Anki](https://apps.ankiweb.net) decks to learn the names of Swiss mountains.
//!
//! The way from a peak to a card:
//!
//! 1. [peaks]: where the peaks are, and in which region
//! 2. [tiles]: download heights and aerial images from swisstopo
//! 3. [terrain]: combine them to a piece of terrain, with coarse [surroundings]
//! 4. [export]: turn it into files for the card, with the help of
//!    - [viewer]: terrain that is drawn on the device
//!    - [mesh], [camera], [sky], [compass], [render] and [webp]: pictures of it
//!    - [map]: where it is on the national map
//! 5. [anki]: put everything in a deck

pub mod anki;
pub mod blur;
pub mod camera;
pub mod compass;
mod download;
pub mod export;
pub mod files;
pub mod map;
pub mod mesh;
pub mod peaks;
mod progress;
pub mod render;
pub mod sky;
pub mod surroundings;
pub mod terrain;
pub mod tiles;
pub mod viewer;
pub mod webp;
