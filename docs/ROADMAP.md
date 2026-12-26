# Roadmap

Ideas for later. The format of the cards was chosen with them in mind:

- A card contains the terrain and not pictures of it, so anything can be drawn from any
  direction.
- Everything is in metres and aligned to the north. A place with known LV95 coordinates is
  at `[easting - center[0], northing - center[1], altitude]` in the scene.
- Unknown fields in the scene are ignored by the viewer, so new ones can be added without
  breaking existing decks. `version` only has to change if existing ones do.
- Importing a newer deck updates the cards and keeps the learning progress.

## Bugs
- [x] **Seeing under the mesh** When the border of the mesh is higher than something on the inside, the underside of the world is rendered aswell. This could maybe be fixed through 1) a wall on the side or 2) checking the direction for each rendered triangles

  Solved with a wall ([src/mesh.rs](../src/mesh.rs)). As the terrain is closed now, triangles
  that face away from the camera are skipped too. Since there are surroundings (see below),
  the wall is only visible in older decks.

## Ideas

- [x] **Swipe to rotate.** Turn the mountain by swiping instead of only watching it rotate
  at a fixed rate.

  Swiping sideways turns it, and swiping up or down tilts it (`createMotion()` in
  [viewer.js](../src/viewer/viewer.js)). Tilting is worth it because with a fixed angle of
  10°, the summit is often hidden behind other mountains, or hard to tell apart from the
  ones behind it. For the 751 peaks in Bern, this is the share of all directions from which
  it is visible, and from which there is also nothing but the sky behind it:

  | angle | visible | in front of the sky |
  |------:|--------:|--------------------:|
  | 0°    | 45 %    | 32 %                |
  | 5°    | 70 %    | 40 %                |
  | 10°   | 85 %    | 29 %                |
  | 20°   | 96 %    | 4 %                 |
  | 30°   | 99 %    | 0 %                 |
  | 45°   | 100 %   | 0 %                 |

  So the limits are 0° and 45°. Further up, there is nothing more to see, and mountains look
  as flat as on a map. A swipe either turns or tilts, but never both: thumbs move in an arc,
  which would tilt the mountain by an estimated 30° to 60° each time somebody turns it.

- [x] **Peak names on the picture.** Draw a line from the summit to its name, similar to
  PeakFinder, but with the name blurred. Either click to reveal it and then grade
  yourself (default Anki behaviour), or type the name into a field. Can be extended to
  several peaks on one card.

  The question only shows a pin for the mountain itself, with its name blurred. After a click
  on it, and on the answer, up to 8 other peaks have a name too (`createPins()` in
  [viewer.js](../src/viewer/viewer.js)). The dots hover slightly above the summits, to not
  hide the shape of the peaks.

  - *Which peaks:* what counts is the distance to the closest higher one, and it counts more
    for main peaks (`Peak::neighbours()` in [peaks.rs](../src/peaks.rs)). The type or the
    altitude alone would mostly find minor summits next to a large one, as half of all peaks
    are a "Hauptgipfel".
  - *Where the names are:* the one to guess is at the top of the picture. Directly above the
    summit, it took the space of the most important neighbour on 7 % of all cards, and on
    25 % at the size of a phone. The others move to the side or disappear if there is not
    enough space, or if their summit is hidden.
  - *When they disappear* is decided in advance for all directions. Otherwise, every fifth
    name would only be there for less than a second while the mountain turns.

  What is left is typing the name, for which Anki has `{{type:Name}}`, and guessing several
  peaks on one card.

- [x] **Regional map on the back.** Show the national base map on the solution side, to
  deepen the understanding of where the mountain is.

  The back shows 20 x 20 km of the national map 1:500'000, with a ring around the mountain
  ([src/map.rs](../src/map.rs)). The map service of swisstopo returns such images too, but
  only allows 20 of them per minute, which is not enough for whole cantons
  ([more about this](performance.md#map-on-the-answer)).

- [x] **Sun, sky and heading.** Add a sky and/or a sun to the background to make it more
  realistic, and a heading indicator (e.g. a north arrow).

  The aerial images contain shadows, so the *sun* is where it was when they were taken. The
  time of every flight is public, and `examples/update_data.rs` calculates the position for
  each peak. Where only one flight is possible, the direction differs by 2° (median) from the
  one of the shadows. But over about every tenth peak, there were flights on several days, and
  it is not published which image was used. The last one fits to the shadows in two of three
  cases, so this is the one that counts. As the sun was always at least 35° high, it would
  never be visible, so it is drawn at a twelfth of its height.

  The colors of the *sky* ([src/sky.rs](../src/sky.rs)) come from photos above Swiss mountains.
  The formula differs from them by 2 to 4 of 255 levels on average.

  With only a sky, the terrain was floating in the air. So there are *surroundings* now, which
  reach up to the horizon ([src/surroundings.rs](../src/surroundings.rs)). They get coarser and
  more blurred with the distance, and disappear in haze. With the detailed tiles, this would
  be a download of 1.4 GB for the Niesen. Instead, two coarse images of Switzerland and the
  countries around it are part of the program, which are 2 MB together. Mountains between the
  camera and the terrain are lowered while drawing, so they never hide it. The outer 15 % of the
  terrain fade into the colors of the surroundings, so there is no visible border.

  The *ridges* around the terrain are soft too, more and more with the distance
  ([src/blur.rs](../src/blur.rs)). The surroundings are drawn on two pictures with a width of only
  400 pixels, which are blurred: one behind the terrain, and one that is drawn over it. So the
  outline of the mountain itself stays sharp. This takes 35 ms more for each exported mountain,
  while the time to draw a frame in the viewer did not change measurably on a laptop.

  When the sun is in the picture, there is a subtle *lens flare* on the line from it through the
  center. It disappears gradually behind mountains and at the edge of the picture. Only the
  viewer draws it (`findFlare()` in [viewer.js](../src/viewer/viewer.js)), not the still picture.

- [ ] **Panorama view.** Switch from orbiting around a peak to the view *from* that peak.
  Advanced: needs terrain far beyond the current radius.

  The surroundings are not detailed enough for this. But `patches` in the scene is a list, and
  the viewer draws all of them. So there can be additional ones that cover a larger area at a
  lower resolution. A possible source is
  [swissALTIRegio](https://www.swisstopo.admin.ch/en/height-model-swissaltiregio) with
  10 m per pixel, as another `Dataset` in [tiles](../src/tiles/mod.rs). The larger
  patches need a hole where there is a better one. `fitCamera()` only knows the orbit
  so far.

## Known limitations

- Behind the national border, the terrain is as coarse as the surroundings, so e.g. the
  southern side of the Matterhorn is blurred. There would be more detailed data of the
  neighbouring countries: heights every 10 m in swissALTIRegio, and images with 5 m per pixel
  in [SWISSIMAGE Background](https://data.geo.admin.ch/browser/#/collections/ch.swisstopo.swissimage).
- The viewer has not been tested on iOS yet, and on Android only with a Pixel 6a.
- Gestures of the app also take effect when swiping over the mountain. Only the new study
  screen of AnkiDroid allows a card to prevent this, with the class `tappable`. In the classic
  one, gestures are disabled by default. AnkiMobile opens the tools or the list of decks when
  swiping sideways, unless this is turned off in its settings.
