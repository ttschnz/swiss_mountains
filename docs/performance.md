# Performance

What took so long, what was done about it, and why the cards look the way they do now.
Measured in December 2026 on a laptop with a Ryzen 7 PRO 7840U (8 cores) and an internet
connection of about 25 Mbit/s, if not mentioned otherwise with the Niesen as example.

## Before and after

|                                      | before  | now           |
|--------------------------------------|--------:|--------------:|
| one mountain, data is in the cache   | 38.6 s  | 0.3 s         |
| one mountain, data has to be downloaded | 325 s | 16 s         |
| canton of Bern (751 peaks), cached   | ~8 h    | 25 s          |
| size of the card                     | 46.8 MB | 0.6 MB        |
| size of the cache for one mountain   | 3.5 GB  | 16 MB         |
| memory                               | 2.2 GB  | 85 MB         |
| program                              | 172 MB  | 18 MB         |
| clean build                          | 190 s   | 70 s          |
| dependencies                         | 560     | 213           |

The time for Bern before is an estimate based on a single mountain. The
[map on the answer](#map-on-the-answer) was added later and is not included.

## Where the time went

| step                                         | time    | reason |
|----------------------------------------------|--------:|--------|
| find the peaks of a canton                   | 40 s    | parsed the borders of all cantons again for each peak |
| download heights into the database           | 129 s   | one row and one entry in a spatial index for each of 27.5 million pixels |
| download images into the database            | 156 s   | same |
| get heights and images from the database     | 8.1 s   | same |
| triangulation                                | 0.9 s   | not needed, as the data is a regular grid |
| find the color of each point                 | 1.5 s   | same |
| draw 360 pictures                            | 22.3 s  | see below |
| create the gif                               | 4.4 s   | looked for the best 256 colors for each picture |
| create the deck                              | 0.9 s   | tried to compress the gif |

Drawing was not slow because of the graphics card, which had almost nothing to do. The
whole terrain was converted and uploaded again for every picture: 1.9 million points with
their colors, which were converted from sRGB to linear colors each time. After that, the
picture was copied pixel by pixel with a separate memory allocation for each of them.

### What changed

- **Peaks and regions** are looked up in a table that is created once
  (`examples/update_data.rs`), instead of searching 150 MB of raw data.
- **Tiles** are simple files. As the position of each value in a file is known, there is no
  need for a database. Only the first part of each file is downloaded, which contains the
  data at a resolution of 4 m.
- **Terrain** is resampled directly from the grid.
- **Peaks** are exported in parallel.

Afterwards, the profile of the new version showed that unpacking the heights was the largest
part, which is why they are stored in a format that does not need this. Now the time is
spread evenly: 30 % for compressing images, 20 % for drawing the picture, 15 % for unpacking
the aerial images, and the rest for everything else.

To repeat this:
```bash
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo build --release
perf record -e cycles:u ./target/release/swiss_mountains_rs --region Uri --offline
perf report --sort symbol
```
`--log_level debug` prints the times for each peak.

## Format of the cards

The same 120 pictures with 1000x625 pixels in different formats. *Visible* is the time until
something is displayed, and in parentheses the same with a processor that is 6 times slower
to simulate a phone. Measured in Chromium 159.

| format                   | size    | create  | visible             | memory  |
|--------------------------|--------:|--------:|--------------------:|--------:|
| gif                      | 25.7 MB | 1.3 s   | 61 ms (214 ms)      | 47 MB   |
| apng                     | 53.0 MB | 6.0 s   |                     |         |
| webp, lossless           | 37.1 MB | 13.2 s  |                     |         |
| webp, quality 65         | 4.0 MB  | 0.4 s   | 46 ms (82 ms)       | 22 MB   |
| mp4 (h264)               | 2.8 MB  | 0.6 s   |                     |         |
| webm (vp9)               | 1.6 MB  | 2.1 s   | 120 ms (147 ms)     | 8 MB    |
| avif (av1)               | 1.5 MB  | 1.5 s   | 40 ms (47 ms)       | 34 MB   |
| svg, 36 pictures         | 7.9 MB  | 0.1 s   | 977 ms (5.9 s)      | 492 MB  |
| svg, 120 pictures        | 26.5 MB | 0.1 s   | 3.6 s (19.9 s)      | 1696 MB |
| **terrain with viewer**  | 0.7 MB  | 0.2 s   | 105 ms (439 ms)     | 34 MB   |

**Terrain with a viewer** is the best option by far, and what is used by default. It is the
smallest one, even though it is not limited to a fixed number of pictures. It is also the
only one that can be extended with the ideas in the [roadmap](ROADMAP.md).

- Anki allows scripts [on all platforms](https://docs.ankiweb.net/templates/styling.html#javascript),
  so there is no need for an add-on. But reading other files from a script does not work
  everywhere. That is why the terrain is a script too, and gets loaded like one.
- Anki only knows about files if they are used by certain html elements. The terrain is
  mentioned in a `<source>`, which is one of them, but does not have an effect on its own.
- The heights need about 90 KB, the aerial image 350 KB, and the surroundings, which were
  added later, 35 KB. The rest is because files in scripts have to be stored as text.
- The names of the peaks are html elements on top of the terrain, which need 0.1 ms per frame.
  Finding out from where they are visible takes 10 ms once, and 1 to 3 ms per frame while
  tilting. On a Pixel 6a, tilting still reaches 60 frames per second.
- Without a graphics card, a single picture takes 0.1 s on all cores. In this case, there is
  only one per second.

**WebP** is the fallback (`--format webp`), as it is
[supported on all platforms](https://github.com/kitschpatrol/yanki/blob/main/docs/file-formats.md).

**SVG** does not work out. Every picture has to contain all visible triangles, because their
order changes while turning. This would be the case with 5000 triangles, while the terrain
has 390000. Browsers need a lot of memory for each of them.

**Lossless** formats are larger than gif, which already discards most colors.

**Videos** are small, but there is none that works everywhere: Anki on the desktop often
[can not play mp4](https://forums.ankiweb.net/t/video-tag-not-working-with-mp4/39927), and
AnkiMobile [does not support webm](https://github.com/kitschpatrol/yanki/blob/main/docs/file-formats.md).
AVIF would be an alternative to WebP, but it is not supported by older devices, and needs a
large library to create it.

## Map on the answer

The answer shows 20 x 20 km of the national map 1:500'000. The simplest way to get it would
be the [map service](https://docs.geo.admin.ch/visualize-data/wms.html) of swisstopo, which
returns any section as an image. But only 20 images with 600x600 pixels per minute
[are allowed](https://www.geo.admin.ch/en/general-terms-of-use-fsdi). The same map is also
published as a single file. It consists of pieces of 13 x 13 km, which can be downloaded
separately. For the 751 peaks in the canton of Bern:

|                        | requests | download | time (estimate) |
|------------------------|---------:|---------:|----------------:|
| map service            | 751      | 113 MB   | 38 min          |
| whole file             | 1        | 662 MB   | 3.5 min         |
| **pieces of the file** | 77       | 39 MB    | 13 s            |

- A single mountain needs 4 to 9 pieces, or 2 to 5 MB. All mountains together need 311 of
  them, or 155 MB.
- As WebP with quality 75, a map has about 150 KB, which makes the decks a quarter larger.
  Without any loss it would be 590 KB, even though the difference is hard to see at four
  times the size.
- Creating a map takes 25 ms, almost only for compressing the image. All of them for Bern
  take 4 s. It was twice as much when the pieces were unpacked again for each peak, so now
  they are stored without compression.

## On a phone

Measured with AnkiDroid 2.25 on a Pixel 6a (2022), using the power sensors it has for each
component. `--sampling` sets the number of points per side. *Power* is what the card needs in
addition to the same one with a still picture, which takes 0.3 to 0.4 W together with the
display. *Outline* is how far the skyline is off on average compared to 2000 points, where the
picture is 1133 pixels wide. This was before there were a wall, a sky and surroundings. On the
laptop, they need about 10 % more time of the graphics card.

| points   | triangles | file    | visible | GPU busy        | power  | outline    |
|---------:|----------:|--------:|--------:|----------------:|-------:|-----------:|
| 125      | 24 000    | 0.58 MB | 0.2 s   | 7 %             | 0.25 W | 2.5 pixels |
| 250      | 97 000    | 0.60 MB | 0.3 s   | 11 %            | 0.27 W | 1.3 pixels |
| **500**  | 391 000   | 0.67 MB | 0.3 s   | 27 %            | 0.31 W | 0.5 pixels |
| 1000     | 1 567 000 | 0.87 MB | 0.4 s   | 60 %            | 0.71 W | 0.2 pixels |
| 2000     | 6 277 000 | 1.54 MB | 0.8 s   | 100 %, 22 fps   | 1.22 W |            |

- **500 is enough.** More points are not visible, but need a lot more power. With 250, the
  difference is hard to see too.
- **It does not get hot.** While turning for 17 minutes without a break, the surface of the
  phone stayed between 33 and 35 °C, compared to 32 °C with a still picture. With the GPU at
  its limit, it reached 41 °C within 5 minutes.
- With 500 points, the GPU stays at its lowest clock rate, from 1000 on it needs a higher
  one. At full speed, a frame with 500 points takes 3 to 4 ms of the 33 ms that are
  available.
- Most of the power does not depend on the terrain, but on the number of frames: with almost
  no triangles it is still 0.25 W, and each additional frame per second costs about 8 mW. An
  animated WebP needs 0.2 W, even though it only has 10 frames per second.
- Nothing is drawn while the screen is off, or while the mountain stands still after swiping.
- What limits the number of triangles is a part of the GPU that does not depend on the number
  of cores. An estimate for a cheap phone with 2 instead of 20 cores is 9 ms per frame, so
  this should be fine as well.

## Drawing without a graphics card

The library that was used (three-d) can only draw without a window through a version of
glutin from 2022, and removed this feature entirely in its current version. wgpu would be the
obvious replacement. The time per picture with 1000x625 pixels and 390000 triangles (ten
times as many for three-d):

|                                          | time   |
|------------------------------------------|-------:|
| three-d, as it was used                  | 62 ms  |
| wgpu, integrated graphics card           | 5 ms   |
| wgpu, without graphics card (in Docker)  | 111 ms |
| own renderer, all cores                  | 10 ms  |

Drawing a grid does not need much, so this is done in 280 lines of code
([src/render.rs](../src/render.rs)). As it is only necessary for the fallback, this is fast
enough. In exchange, there is no need for a graphics card, drivers and a display server.

The sky and the surroundings were added later. With them, a picture takes 1.7 times as long,
and a whole export about 15 % longer. The animated WebP from above has 4.9 instead of 4.1 MB,
because the background is not black anymore.
