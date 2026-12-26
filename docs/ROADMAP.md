# Roadmap

Ideas for later. None of this is implemented yet, but the format of the cards was chosen
with them in mind:

- A card contains the terrain and not pictures of it, so anything can be drawn from any
  direction.
- Everything is in metres and aligned to the north. A place with known LV95 coordinates is
  at `[easting - center[0], northing - center[1], altitude]` in the scene.
- Unknown fields in the scene are ignored by the viewer, so new ones can be added without
  breaking existing decks. `version` only has to change if existing ones do.
- Importing a newer deck updates the cards and keeps the learning progress.

## Bugs
- [x] **Seeing under the mesh** When the border of the mesh is higher than something on the inside, the underside of the world is rendered aswell. This could maybe be fixed through 1) a wall on the side or 2) checking the direction for each rendered triangles

  Solved with a wall ([src/mesh.rs](../src/mesh.rs)). It is also there where the terrain
  ends at the national border. As the terrain is closed now, triangles that face away from
  the camera are skipped too.

## Ideas

- [ ] **Swipe to rotate.** Turn the mountain by swiping instead of only watching it rotate
  at a fixed rate.

  `frame()` in [viewer.js](../src/viewer/viewer.js) calculates the heading from the
  time. It would have to come from pointer events on the canvas instead. Needs
  `touch-action: none` to not scroll the page, and the class `tappable`, so that
  AnkiDroid does not treat it as a gesture to answer the card. `getStartTime()`
  shows how to keep the heading for the answer.

- [ ] **Peak names on the picture.** Draw a line from the summit to its name, similar to
  PeakFinder, but with the name blurred. Either click to reveal it and then grade
  yourself (default Anki behaviour), or type the name into a field. Can be extended to
  several peaks on one card.

  Add the names and coordinates of the peaks in the area to the scene (`peaks::all()`
  has all of them), project them like the vertex shader does, and place html elements
  on top of the canvas. To know whether a summit is hidden, follow the line of sight
  through the decoded heights. For typing, Anki has `{{type:Name}}`.

- [ ] **Regional map on the back.** Show the national base map on the solution side, to
  deepen the understanding of where the mountain is.

  The notes already have the fields `Easting`, `Northing` and `Map`, and the back
  already shows `Map`. All that is missing is to put an image in there. The map service
  of swisstopo returns any section, about 150 KB for 20 x 20 km:
  `https://wms.geo.admin.ch/?SERVICE=WMS&REQUEST=GetMap&VERSION=1.3.0&LAYERS=ch.swisstopo.pixelkarte-farbe&STYLES=&CRS=EPSG:2056&BBOX=2606000,1156000,2626000,1176000&WIDTH=600&HEIGHT=600&FORMAT=image/jpeg`

- [ ] **Sun, sky and heading.** Add a sky and/or a sun to the background to make it more
  realistic, and a heading indicator (e.g. a north arrow).

  The sky can be drawn in `draw()` before the terrain. `cameraAxes()` tells for each
  pixel in which direction it is, and the heading is known anyway.

- [ ] **Panorama view.** Switch from orbiting around a peak to the view *from* that peak.
  Advanced: needs terrain far beyond the current radius.

  `patches` in the scene is a list, and the viewer draws all of them. So there can be
  additional ones that cover a larger area at a lower resolution. A possible source is
  [swissALTIRegio](https://www.swisstopo.admin.ch/en/height-model-swissaltiregio) with
  10 m per pixel, as another `Dataset` in [tiles](../src/tiles/mod.rs). The larger
  patches need a hole where there is a better one. `fitCamera()` only knows the orbit
  so far.

## Known limitations

- The terrain ends at the national border, so e.g. the southern side of the Matterhorn is
  missing. swissALTIRegio covers the neighbouring countries as well, but there are no
  aerial images of them.
- The viewer has not been tested on iOS yet, and on Android only with a Pixel 6a.
