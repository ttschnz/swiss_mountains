/*
 * Shows the terrain around a mountain in an Anki card. It turns slowly by itself, until
 * somebody swipes over it.
 *
 * The card contains an element with the class "mountain". In it is a picture, and the
 * name of the file with the terrain (see src/viewer/mod.rs for its content):
 *
 *   <div class="mountain"><img src="niesen.webp"><source src="niesen.js"></div>
 *
 * The picture is replaced as soon as the terrain is visible, and stays if anything does
 * not work, e.g. because there is no WebGL.
 *
 * Anki runs on very different browsers, so this only uses what is known to work in all
 * of them. In particular:
 * - Files are loaded as scripts, as reading them with fetch() is not allowed everywhere.
 * - It does not wait for events like DOMContentLoaded, as cards may get added to a page
 *   that was loaded long ago.
 * - The page can stay the same for many cards, or be reloaded for each side of a card.
 */
(function () {
  "use strict";

  const FORMAT_VERSION = 1;
  /**
   * Colors of the wall around the terrain, at its lower end and at the altitude of the highest
   * point. It is only visible in decks that do not contain the surroundings yet.
   */
  const WALL = [[44, 46, 52], [118, 116, 114]];
  /** Where the sun usually was, for decks that do not contain it yet. */
  const DEFAULT_SUN = [155, 50];
  /** The sun is drawn this many times lower than it was. The same as in src/sky.rs. */
  const SUN_SCALE = 12;
  /** The compass direction at the start. The same as in the picture. */
  const START_HEADING = 270;
  const DEGREES_PER_SECOND = 10;
  /** Milliseconds between two frames. Higher rates would only drain the battery. */
  const FRAME_TIME = 30;
  /** Without a graphics card, a single frame can keep all processors busy for 0.1 s. */
  const FRAME_TIME_WITHOUT_GPU = 1000;
  const MAX_PIXEL_RATIO = 2.5;
  /**
   * How far a swipe across the whole picture turns or tilts the mountain. This makes its
   * lower slopes follow the finger.
   */
  const DEGREES_PER_WIDTH = 180;
  /** In pixels. Shorter movements are only a tap. */
  const MIN_SWIPE = 8;
  /** Seconds until the mountain stands still after a swipe. */
  const GLIDE_TIME = 0.4;

  // --- terrain ---------------------------------------------------------------------------

  /** Counterpart of src/viewer/heights.rs, which describes the format. 0 is no data. */
  function decodeHeights(bytes, size) {
    const ESCAPE = 20;
    const ESCAPED_BITS = 18;
    let position = 0;
    let buffer = 0;
    let available = 0;
    function read(count) {
      while (available < count) {
        // at most 24 bits are needed at once
        buffer = ((buffer << 8) | bytes[position++]) & 0x3ffffff;
        available += 8;
      }
      available -= count;
      return (buffer >> available) & ((1 << count) - 1);
    }

    const heights = new Uint16Array(size * size);
    let startOfRow = 0;
    let sum = 16;
    let count = 4;
    for (let row = 0; row < size; row++) {
      const [first, last] = columnsInside(row, size);
      const [firstAbove, lastAbove] = columnsInside(row - 1, size);
      for (let column = first; column <= last; column++) {
        const index = row * size + column;
        const hasLeft = column > first;
        const hasAbove = column >= firstAbove && column <= lastAbove;
        const left = hasLeft ? heights[index - 1] : 0;
        const above = hasAbove ? heights[index - size] : 0;
        let prediction;
        if (hasLeft && hasAbove && column > firstAbove) {
          const aboveLeft = heights[index - size - 1];
          if (left && above && aboveLeft) {
            prediction = left + above - aboveLeft;
          } else {
            prediction = !left === !aboveLeft ? above : left;
          }
        } else {
          prediction = hasLeft ? left : hasAbove ? above : startOfRow;
        }

        let bits = 0;
        while ((2 * count) << bits < sum) bits++;
        let ones = 0;
        while (ones < ESCAPE && read(1)) ones++;
        const mapped = ones < ESCAPE ? (ones << bits) | read(bits) : read(ESCAPED_BITS);
        sum += mapped;
        if (++count === 64) {
          sum >>= 1;
          count >>= 1;
        }
        heights[index] = prediction + ((mapped >> 1) ^ -(mapped & 1));
        if (column === first) startOfRow = heights[index];
      }
    }
    return heights;
  }

  /** The first and last column in the circle. See Area::is_inside. */
  function columnsInside(row, size) {
    const y = 2 * row + 1 - size;
    // largest x for which x² + y² < size²
    let x = Math.ceil(Math.sqrt(Math.max(size * size - y * y, 0))) - 1;
    if ((x + size) % 2 === 0) x--; // the coordinates of the samples are 1 - size, 3 - size...
    return row < 0 || x < 0 ? [0, -1] : [(size - 1 - x) / 2, (size - 1 + x) / 2];
  }

  function decodeBase64(text) {
    const binary = atob(text);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  }

  /**
   * Returns the surfaces of a patch as triangles between points: the terrain up to a round
   * border, and the wall below it. Points are given in metres to the east and north of the
   * center, and above sea level. They start with the ones of the grid. The corners of all
   * triangles are in counterclockwise order when looking at them from the outside.
   *
   * Counterpart of src/mesh.rs, which contains more explanations.
   */
  function createMesh(patch) {
    const BASE_HEIGHT = 0.02;
    // States of the points on the grid. 0 is no data.
    const HIDDEN = 1; // outside of the border
    const VISIBLE = 2;

    const size = patch.grid;
    const heights = decodeHeights(decodeBase64(patch.heights), size);
    const states = new Uint8Array(size * size);
    let points = new Float32Array(3 * size * (size + 50)); // gets larger if necessary
    let pointCount = 0;
    function addPoint(x, y, z) {
      if (3 * pointCount === points.length) {
        const larger = new Float32Array(2 * points.length);
        larger.set(points);
        points = larger;
      }
      points[3 * pointCount] = x;
      points[3 * pointCount + 1] = y;
      points[3 * pointCount + 2] = z;
      return pointCount++;
    }

    let highest = 0;
    for (let row = 0, index = 0; row < size; row++) {
      const y = 2 * row + 1 - size;
      for (let column = 0; column < size; column++, index++) {
        const x = 2 * column + 1 - size;
        const height = heights[index];
        const altitude = height ? patch.base + patch.step * height : NaN;
        addPoint((x / size) * patch.radius, (-y / size) * patch.radius, altitude);
        if (height) {
          states[index] = x * x + y * y < (size - 3) * (size - 3) ? VISIBLE : HIDDEN;
          if (height > highest) highest = height;
        }
      }
    }
    const border = patch.radius * (1 - 3 / size);
    const top = patch.base + patch.step * highest;
    // 1 is the lowest height
    const bottom = patch.base + patch.step - BASE_HEIGHT * patch.radius;

    // Two triangles per cell of the grid, and some more where the border divides them.
    const terrain = new Uint32Array(3 * (2 * size * size + 8 * size));
    let count = 0;
    const wall = [];
    const isVisible = (index) => states[index] === VISIBLE;

    /** Adds the point at which the edge between two others crosses the border. */
    function cut(a, b) {
      // always in the same order, to get the same point for the triangles on both sides
      if (a > b) return cut(b, a);
      const distance = (index) => Math.hypot(points[3 * index], points[3 * index + 1]);
      const t = (border - distance(a)) / (distance(b) - distance(a));
      const mix = (axis) => (1 - t) * points[3 * a + axis] + t * points[3 * b + axis];
      return addPoint(mix(0), mix(1), mix(2));
    }

    /** The terrain has to be on the left side of the line from a to b. */
    function addWall(a, b) {
      const belowA = addPoint(points[3 * a], points[3 * a + 1], bottom);
      const belowB = addPoint(points[3 * b], points[3 * b + 1], bottom);
      wall.push(a, belowA, b, b, belowA, belowB);
    }

    /** Adds a wall along an edge of the terrain if there is no data for the point behind it. */
    function closeEdge(a, b, behind) {
      if (states[behind] || !(isVisible(a) || isVisible(b))) return;
      const start = isVisible(a) ? a : cut(a, b);
      const end = isVisible(b) ? b : cut(a, b);
      addWall(start, end);
    }

    function addTerrain(a, b, c) {
      terrain[count++] = a;
      terrain[count++] = b;
      terrain[count++] = c;
    }

    /** Adds the part of a triangle that is within the border. */
    function addTriangle(a, b, c) {
      const visibleCount = isVisible(a) + isVisible(b) + isVisible(c);
      if (visibleCount === 0) return;
      if (visibleCount === 3) {
        addTerrain(a, b, c);
        return;
      }
      // One of the corners is alone on its side of the border. Start with that one.
      const isAlone = (index) => isVisible(index) === (visibleCount === 1);
      if (isAlone(b)) return addTriangle(b, c, a);
      if (isAlone(c)) return addTriangle(c, a, b);
      const ab = cut(a, b);
      const ac = cut(a, c);
      if (visibleCount === 1) {
        addTerrain(a, ab, ac);
        addWall(ab, ac);
      } else {
        addTerrain(ab, b, c);
        addTerrain(ab, c, ac);
        addWall(ac, ab);
      }
    }

    for (let row = 1; row < size; row++) {
      for (let column = 1; column < size; column++) {
        const se = row * size + column;
        const ne = se - size;
        const sw = se - 1;
        const nw = ne - 1;
        const visibleCount = isVisible(nw) + isVisible(ne) + isVisible(sw) + isVisible(se);
        if (visibleCount === 0) continue;
        if (
          visibleCount === 4 &&
          states[sw - 1] && states[ne - size] && states[sw + size] && states[ne + 1]
        ) {
          // The same as below, but faster. This is the case for almost all cells.
          addTerrain(nw, sw, ne);
          addTerrain(ne, sw, se);
          continue;
        }
        if (states[nw] && states[sw] && states[ne]) {
          closeEdge(nw, sw, sw - 1);
          closeEdge(sw, ne, se);
          closeEdge(ne, nw, ne - size);
          addTriangle(nw, sw, ne);
        }
        if (states[ne] && states[sw] && states[se]) {
          closeEdge(ne, sw, nw);
          closeEdge(sw, se, sw + size);
          closeEdge(se, ne, ne + 1);
          addTriangle(ne, sw, se);
        }
      }
    }
    return {
      points: points.subarray(0, 3 * pointCount),
      terrain: terrain.subarray(0, count),
      wall: new Uint32Array(wall),
      bottom,
      top,
    };
  }

  /**
   * Moves all triangles to the end that reach further out than a distance, as they are drawn
   * differently. Returns how many values belong to the others.
   */
  function moveEdge({ points, terrain }, distance) {
    const isInside = (index) =>
      points[3 * index] ** 2 + points[3 * index + 1] ** 2 <= distance ** 2;
    const edge = [];
    let count = 0;
    for (let i = 0; i < terrain.length; i += 3) {
      const [a, b, c] = [terrain[i], terrain[i + 1], terrain[i + 2]];
      if (isInside(a) && isInside(b) && isInside(c)) {
        terrain[count++] = a;
        terrain[count++] = b;
        terrain[count++] = c;
      } else {
        edge.push(a, b, c);
      }
    }
    terrain.set(edge, count);
    return count;
  }

  /**
   * Returns rings around the terrain as triangles between points, and a wall below the first
   * one. The points also contain the altitude of the terrain in the same direction.
   * `coordinates` are their positions on the image, from 0 to 1. Counterpart of
   * src/surroundings.rs, which contains more explanations.
   */
  function createSurroundings({ radius, rings, sectors, base, step, heights, overlap, fade }) {
    const [first, last] = radius;
    const values = decodeBase64(heights);
    // Each line of points is a ring, except for the first one, where the wall ends. The first
    // point of a line is needed twice, once for each side of the image.
    const lines = rings + 2;
    const points = new Float32Array(4 * lines * (sectors + 1));
    const coordinates = new Float32Array(2 * lines * (sectors + 1));
    const triangles = new Uint32Array(6 * (lines - 1) * sectors);
    let count = 0;
    for (let line = 0, index = 0; line < lines; line++) {
      const ring = Math.max(line - 1, 0);
      const distance = first * Math.pow(last / first, ring / rings);
      for (let sector = 0; sector <= sectors; sector++, index++) {
        const angle = (2 * Math.PI * sector) / sectors;
        const [x, y] = [distance * Math.sin(angle), distance * Math.cos(angle)];
        const altitude = line === 0
          ? base - 0.02 * first
          : base + step * values[ring * sectors + (sector % sectors)];
        points.set([x, y, altitude, base + step * values[sector % sectors]], 4 * index);
        const column = overlap + ((1 - 2 * overlap) * sector) / sectors;
        const row = Math.log(distance / fade) / Math.log(last / fade);
        coordinates.set([column, row], 2 * index);
        if (line < lines - 1 && sector < sectors) {
          const [a, b, c, d] = [index, index + 1, index + sectors + 1, index + sectors + 2];
          triangles.set([a, b, c, b, d, c], count);
          count += 6;
        }
      }
    }
    return { points, coordinates, triangles };
  }

  // --- camera ----------------------------------------------------------------------------

  /** Counterpart of src/camera.rs, which contains more explanations. */
  const CAMERA = { distance: 1.8, elevation: 10, fill: 0.96, spaceAbove: 0.8 };

  /**
   * How far the camera can be tilted. Near the horizon, summits stand out against the sky,
   * like when seen from the ground. Higher up, they are less often hidden behind others:
   * from 15 % of all directions at 10°, and from almost none at 45°. From there on, mountains
   * would only look flatter, like on a map. See docs/ROADMAP.md.
   */
  const ELEVATION_RANGE = [0, 45];

  /** Chooses the section such that everything is completely visible in all directions. */
  function fitCamera(mesh, radius, aspect, elevation = CAMERA.elevation) {
    const { points, bottom: lowest, top: highest } = mesh;
    const distance = CAMERA.distance * radius;
    const sin = Math.sin((elevation * Math.PI) / 180);
    const cos = Math.cos((elevation * Math.PI) / 180);
    const target = (lowest + highest) / 2;

    let width = 0;
    let bottom = Infinity;
    let top = -Infinity;
    for (let i = 0; i < points.length; i += 3) {
      const height = points[i + 2] - target;
      if (height !== height) continue; // NaN, as there is no data
      const r = Math.sqrt(points[i] * points[i] + points[i + 1] * points[i + 1]);
      const depth = distance - height * sin;
      width = Math.max(width, r / Math.sqrt(depth * depth - r * cos * (r * cos)));
      top = Math.max(
        top,
        (height * cos + r * sin) / (depth + r * cos),
        (height * cos - r * sin) / (depth - r * cos),
      );
      bottom = Math.min(
        bottom,
        (height * cos + r * sin) / (depth + r * cos),
        (height * cos - r * sin) / (depth - r * cos),
      );
    }
    const halfWidth = Math.max(width, ((top - bottom) / 2) * aspect) / CAMERA.fill;
    const halfHeight = halfWidth / aspect;
    const remaining = 2 * halfHeight * CAMERA.fill - (top - bottom);
    return {
      distance,
      target,
      highest,
      elevation,
      extent: [halfWidth, halfHeight],
      shift: (top + bottom) / 2 + (CAMERA.spaceAbove - 0.5) * remaining,
    };
  }

  /**
   * Returns the points of a mesh that matter for fitCamera(), which would be too slow for
   * tilting with all of them. While turning, points at the same distance from the center
   * move on the same circle. So only the highest and the lowest one are needed for each
   * distance, and it does not matter in which direction they are.
   */
  function findOutline({ points, bottom, top }, radius) {
    const DISTANCES = 2000;
    const outline = new Float32Array(6 * DISTANCES);
    for (let i = 2; i < outline.length; i += 3) outline[i] = NaN;
    for (let i = 0; i < points.length; i += 3) {
      const height = points[i + 2];
      if (height !== height) continue; // NaN, as there is no data
      const r = Math.sqrt(points[i] * points[i] + points[i + 1] * points[i + 1]);
      const index = 6 * Math.floor((r / radius) * DISTANCES);
      // comparisons with NaN are always false
      if (!(height <= outline[index + 2])) {
        outline[index] = r;
        outline[index + 2] = height;
      }
      if (!(height >= outline[index + 5])) {
        outline[index + 3] = r;
        outline[index + 5] = height;
      }
    }
    return { points: outline, bottom, top };
  }

  /** The axes of a camera looking towards a compass direction (0 is north, 90 is east). */
  function cameraAxes(heading, elevation) {
    const [h, e] = [(heading * Math.PI) / 180, (elevation * Math.PI) / 180];
    return {
      right: [Math.cos(h), -Math.sin(h), 0],
      up: [Math.sin(h) * Math.sin(e), Math.cos(h) * Math.sin(e), Math.cos(e)],
      forward: [Math.sin(h) * Math.cos(e), Math.cos(h) * Math.cos(e), -Math.sin(e)],
    };
  }

  // --- drawing ---------------------------------------------------------------------------

  /** Where a point is in the picture. `w` is its distance. */
  const PROJECTION = `
    uniform vec3 right, up, forward;
    uniform vec2 extent;
    uniform float distance, target, shift;
    vec4 project(vec3 point) {
      vec3 p = vec3(point.xy, point.z - target);
      float depth = dot(p, forward) + distance;
      float near = 0.03 * distance, far = 6.0 * distance;
      return vec4(
        dot(p, right) / extent.x,
        (dot(p, up) - shift * depth) / extent.y,
        (depth * (far + near) - 2.0 * far * near) / (far - near),
        depth
      );
    }`;

  /** Counterpart of src/sky.rs, which contains more explanations. */
  const SKY_COLOR = `
    uniform vec3 sun; // its direction
    vec3 skyColor(vec3 direction) {
      vec3 d = normalize(direction);
      float height = degrees(d.z) + 1.5;
      height = (height + sqrt(height * height + 2.0)) / 2.0;
      height /= sqrt(1.0 + height * height / 256.0);
      vec3 light = vec3(2.0, 5.5, 11.5) / (height + vec3(1.5, 2.5, 3.5));
      float angle = degrees(length(d - sun));
      light += vec3(0.9, 1.5, 3.0) * exp(-angle / 22.0); // glow
      light += 4.0 / (angle * angle + 0.1); // glare
      return 1.0 - exp(-light);
    }`;

  /** What the shaders need to draw something with the image of the surroundings. */
  const BLURRED_VARYINGS = `
    varying vec3 direction; // from the camera
    varying float haze; // increases linearly from 0 to 1
  `;
  const BLURRED_POSITION = `
      direction = vec3(visible.xy, visible.z - target) + distance * forward;
      haze = (gl_Position.w / radius - 1.8) / 8.0;`;
  const BLURRED_COLOR = `
    uniform sampler2D blurredImage;
    ${BLURRED_VARYINGS}
    ${SKY_COLOR}
    vec3 blurredColor(vec2 position) {
      float clear = 1.0 - clamp(haze, 0.0, 1.0);
      vec3 color = texture2D(blurredImage, position).rgb;
      return mix(skyColor(direction), color, pow(clear, 1.1));
    }`;

  /**
   * The surroundings are blurred, including the outlines of their mountains. For this, they are
   * drawn on two small pictures first. One is behind the terrain, so its outline stays sharp. The
   * other one is in front of it, and also contains the closest part of the terrain. Counterpart of
   * src/blur.rs, which contains more explanations.
   */
  const LAYER = { width: 400, radius: [1.3, 7], opaque: 0.15, cut: 0.18 };

  /** How much a point is blurred, from 0 to 1. `away` is relative to the border. */
  const BLUR = `
    uniform float border; // of the terrain
    uniform bool isFront;
    float blurAt(vec2 point) {
      float away = length(point) / border;
      if (!isFront) return clamp((away - 1.36) / 2.0, 0.02, 1.0);
      float front = dot(normalize(point), -normalize(forward.xy));
      return clamp((away - 0.85) / 0.88, 0.0, 1.0) * smoothstep(0.2, 0.5, front);
    }`;

  const VERTEX_SHADER = `
    attribute vec3 point;
    uniform float radius, bottom, top;
    varying vec2 position; // on the texture, from 0 to 1
    varying float height; // from 0 at the bottom to 1 at the highest point
    ${PROJECTION}
    void main() {
      gl_Position = project(point);
      position = 0.5 + vec2(point.x, -point.y) / (2.0 * radius);
      height = (point.z - bottom) / (top - bottom);
    }`;

  const FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D image;
    uniform bool isWall;
    varying vec2 position;
    varying float height;
    void main() {
      vec3 wall = mix(vec3(${WALL[0]}), vec3(${WALL[1]}), height) / 255.0;
      gl_FragColor = vec4(isWall ? wall : texture2D(image, position).rgb, 1.0);
    }`;

  /** The outer part of the terrain, which turns into the surroundings. */
  const EDGE_VERTEX_SHADER = `
    attribute vec3 point;
    uniform float radius;
    varying vec2 position; // on the texture, from 0 to 1
    varying float blur;
    ${BLURRED_VARYINGS}
    ${PROJECTION}
    ${BLUR}
    void main() {
      vec3 visible = point;
      gl_Position = project(visible);
      ${BLURRED_POSITION}
      position = 0.5 + vec2(point.x, -point.y) / (2.0 * radius);
      blur = blurAt(point.xy);
    }`;

  const EDGE_FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D image;
    uniform bool isLayer;
    uniform float radius, overlap;
    // Where the terrain starts to turn into the surroundings, where it ends, and where they end.
    uniform vec3 distances;
    varying vec2 position;
    varying float blur;
    ${BLURRED_COLOR}
    /** Counterpart of Surroundings::fade_at in src/surroundings.rs. */
    vec3 fade(vec3 color) {
      vec2 p = vec2(position.x - 0.5, 0.5 - position.y) * 2.0 * radius;
      float away = max(length(p), distances.x);
      float turn = fract(atan(p.x, p.y) / ${2 * Math.PI});
      float row = log(away / distances.x) / log(distances.z / distances.x);
      vec3 blurred = blurredColor(vec2(mix(overlap, 1.0 - overlap, turn), row));
      return mix(color, blurred, smoothstep(distances.x, distances.y, away));
    }
    void main() {
      vec3 color = texture2D(image, position).rgb;
      // the layer in front of it already hides this part completely
      if (!isLayer && blur > ${LAYER.cut}) discard;
      gl_FragColor = vec4(fade(color), isLayer ? blur : 1.0);
    }`;

  const SKY_VERTEX_SHADER = `
    attribute vec2 position; // in the picture, from -1 to 1
    uniform vec3 right, up, forward;
    uniform vec2 extent;
    uniform float shift;
    varying vec3 direction;
    varying vec2 place; // on the layer, from 0 to 1
    void main() {
      gl_Position = vec4(position, 1.0, 1.0); // behind everything else
      place = 0.5 + 0.5 * position;
      direction = forward + position.x * extent.x * right + (position.y * extent.y + shift) * up;
    }`;

  const SKY_FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D layer; // the surroundings behind the terrain
    uniform bool hasLayer;
    varying vec3 direction;
    varying vec2 place;
    ${SKY_COLOR}
    void main() {
      vec4 surroundings = hasLayer ? texture2D(layer, place) : vec4(0.0);
      gl_FragColor = vec4(mix(skyColor(direction), vec3(0.0), surroundings.a) + surroundings.rgb, 1.0);
    }`;

  const SURROUNDINGS_VERTEX_SHADER = `
    attribute vec4 point; // the last value is the altitude of the terrain in this direction
    attribute vec2 coordinate;
    uniform float radius; // of the terrain
    varying vec2 position; // on the image, from 0 to 1
    varying float blur;
    ${BLURRED_VARYINGS}
    ${PROJECTION}
    ${BLUR}
    /**
     * Mountains between the camera and the terrain are lowered, so they do not hide it.
     * Counterpart of View::visible_altitude in src/camera.rs.
     */
    float visibleAltitude() {
      vec3 camera = -distance * forward;
      float front = dot(normalize(point.xy), normalize(camera.xy));
      float progress = (length(point.xy) - border) / (length(camera.xy) - border);
      float below = target + camera.z - 0.07 * distance;
      float limit = mix(point.w, below, clamp(progress, 0.0, 1.0));
      return mix(point.z, min(point.z, limit), clamp((front - 0.2) / 0.4, 0.0, 1.0));
    }
    void main() {
      vec3 visible = vec3(point.xy, visibleAltitude());
      gl_Position = project(visible);
      position = coordinate;
      blur = blurAt(point.xy);
      ${BLURRED_POSITION}
    }`;

  const SURROUNDINGS_FRAGMENT_SHADER = `
    precision highp float;
    varying vec2 position;
    varying float blur;
    ${BLURRED_COLOR}
    void main() {
      gl_FragColor = vec4(blurredColor(position), blur);
    }`;

  /** Draws a layer. */
  const LAYER_VERTEX_SHADER = `
    attribute vec2 position; // in the picture, from -1 to 1
    varying vec2 place; // on the layer, from 0 to 1
    void main() {
      gl_Position = vec4(position, 0.0, 1.0);
      place = 0.5 + 0.5 * position;
    }`;

  const LAYER_FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D layer;
    varying vec2 place;
    void main() {
      gl_FragColor = texture2D(layer, place);
    }`;

  /**
   * The pixels that are averaged. Further away, not all of them are needed, so the others count
   * more. Contains their position and how much they count.
   */
  const BLUR_SAMPLES = (() => {
    const samples = [];
    const reach = Math.ceil(LAYER.radius[1]);
    for (let y = -reach; y <= reach; y++) {
      for (let x = -reach; x <= reach; x++) {
        const square = x * x + y * y;
        if (square >= LAYER.radius[1] ** 2) continue;
        if (square <= 5) samples.push([x, y, 1]);
        else if (square <= 16) (x + y) % 2 === 0 && samples.push([x, y, 2]);
        else if (x % 2 === 0 && y % 2 === 0) samples.push([x, y, 4]);
      }
    }
    return samples;
  })();

  const BLUR_FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D layer; // the last value is how much it is blurred, and 0 if there is nothing
    uniform vec2 size; // in pixels
    // much faster to compile than one line of code for each of them
    uniform vec3 samples[${BLUR_SAMPLES.length}];
    uniform bool isFront;
    varying vec2 place;
    float ownRadius;
    vec4 sum = vec4(0.0);
    float total = 0.0;
    float radiusOf(float blur) {
      return blur > 0.0
        ? mix(${LAYER.radius[0].toFixed(2)}, ${LAYER.radius[1].toFixed(2)}, blur)
        : ${LAYER.radius[1].toFixed(2)};
    }
    void add(vec2 offset, float count) {
      vec4 color = texture2D(layer, place + offset / size);
      float radius = radiusOf(color.a);
      // what is further away does not cover what is in front of it
      if (!isFront || color.a == 0.0) radius = min(radius, ownRadius);
      float square = radius * radius;
      float weight = count * max(1.0 - dot(offset, offset) / square, 0.0) / square;
      float alpha = isFront
        ? min(color.a / ${LAYER.opaque}, 1.0)
        : (color.a > 0.0 ? 1.0 : 0.0);
      sum += weight * alpha * vec4(color.rgb, 1.0);
      total += weight;
    }
    void main() {
      ownRadius = radiusOf(texture2D(layer, place).a);
      for (int i = 0; i < ${BLUR_SAMPLES.length}; i++) add(samples[i].xy, samples[i].z);
      gl_FragColor = sum / total;
    }`;

  /**
   * Reflections of the sun in the lens. They are on the line from the sun through the center of
   * the picture: 1 is at the sun, 0 in the center, and -1 on the opposite side. The size is
   * relative to half of the width, and the colors are added to the picture.
   */
  const FLARE = [
    { place: 0.5, size: 0.045, color: [0.234, 0.175, 0.078] },
    { place: 0.2, size: 0.02, color: [0.234, 0.273, 0.195] },
    { place: -0.3, size: 0.06, color: [0.078, 0.175, 0.117] },
    { place: -0.55, size: 0.03, color: [0.254, 0.175, 0.098] },
    { place: -0.85, size: 0.13, color: [0.078, 0.117, 0.195] },
    { place: -1.25, size: 0.2, color: [0.137, 0.078, 0.156] },
  ];

  const FLARE_VERTEX_SHADER = `
    attribute vec2 position; // in the picture, from -1 to 1
    varying vec2 place;
    void main() {
      gl_Position = vec4(position, 0.0, 1.0);
      place = position;
    }`;

  const FLARE_FRAGMENT_SHADER = `
    precision highp float;
    uniform vec2 sunPlace; // in the picture
    uniform float aspect, strength;
    varying vec2 place;
    /** A disc with a soft edge that is a bit brighter towards the outside. */
    float disc(float center, float size) {
      vec2 offset = place - center * sunPlace;
      float away = length(vec2(offset.x, offset.y / aspect)) / size;
      return (0.4 + 0.6 * away * away) * (1.0 - smoothstep(0.85, 1.0, away));
    }
    void main() {
      vec3 light = vec3(0.0);
      ${FLARE.map(({ place, size, color }) =>
        `light += disc(${place.toFixed(3)}, ${size.toFixed(3)}) * vec3(${color});`).join("\n      ")}
      gl_FragColor = vec4(strength * light, 1.0);
    }`;

  /**
   * Returns programs and the locations of their uniforms, or null if that is not possible. Each
   * one is given as a vertex and a fragment shader.
   */
  function createPrograms(gl, shaders) {
    const programs = shaders.map(([vertexShader, fragmentShader]) => {
      const program = gl.createProgram();
      for (const [type, source] of [
        [gl.VERTEX_SHADER, vertexShader],
        [gl.FRAGMENT_SHADER, fragmentShader],
      ]) {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        gl.attachShader(program, shader);
      }
      gl.linkProgram(program);
      return program;
    });
    // The browser can prepare several of them at once, until it is asked for a result.
    if (!programs.every((program) => gl.getProgramParameter(program, gl.LINK_STATUS))) return null;
    return programs.map((program) => {
      const uniforms = {};
      for (let i = 0; i < gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS); i++) {
        const { name } = gl.getActiveUniform(program, i);
        uniforms[name] = gl.getUniformLocation(program, name);
      }
      return { program, uniforms };
    });
  }

  /** Draws a mountain on a canvas. Returns null if WebGL is not available. */
  function createRenderer(canvas) {
    const options = { alpha: false, antialias: true, powerPreference: "low-power" };
    const gl = canvas.getContext("webgl2", options) || canvas.getContext("webgl", options);
    if (!gl) return null;
    const info = gl.getExtension("WEBGL_debug_renderer_info");
    const device = gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER);
    const hasGpu = !/swiftshader|llvmpipe|softpipe|software|basic render/i.test(device);
    const isVersion2 = typeof WebGL2RenderingContext !== "undefined" &&
      gl instanceof WebGL2RenderingContext;
    // more than 65536 points
    if (!isVersion2 && !gl.getExtension("OES_element_index_uint")) return null;

    const programs = createPrograms(gl, [
      [VERTEX_SHADER, FRAGMENT_SHADER],
      [EDGE_VERTEX_SHADER, EDGE_FRAGMENT_SHADER],
      [SURROUNDINGS_VERTEX_SHADER, SURROUNDINGS_FRAGMENT_SHADER],
      [LAYER_VERTEX_SHADER, BLUR_FRAGMENT_SHADER],
      [LAYER_VERTEX_SHADER, LAYER_FRAGMENT_SHADER],
      [SKY_VERTEX_SHADER, SKY_FRAGMENT_SHADER],
      [FLARE_VERTEX_SHADER, FLARE_FRAGMENT_SHADER],
    ]);
    if (!programs) return null;
    const [
      terrainProgram, edgeProgram, surroundingsProgram, blurProgram, layerProgram, skyProgram,
      flareProgram,
    ] = programs;
    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL); // the sky is as far away as possible
    gl.enable(gl.CULL_FACE); // what is seen from behind is always hidden
    /** A triangle that covers the whole picture. */
    const everything = createBuffer(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]));

    function createBuffer(type, content) {
      const buffer = gl.createBuffer();
      gl.bindBuffer(type, buffer);
      gl.bufferData(type, content, gl.STATIC_DRAW);
      return buffer;
    }

    /** Without an image, it is empty and has the given size. */
    function createTexture(image, width, height) {
      const texture = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, texture);
      if (image) {
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, image);
      } else {
        const { TEXTURE_2D, RGBA, UNSIGNED_BYTE } = gl;
        gl.texImage2D(TEXTURE_2D, 0, RGBA, width, height, 0, RGBA, UNSIGNED_BYTE, null);
      }
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      return texture;
    }

    /**
     * Creates the pictures for the surroundings: one without and two with blur. The first one is
     * used for both layers.
     */
    function createLayers(width, height) {
      const [sharp, back, front] = [gl.NEAREST, gl.LINEAR, gl.LINEAR].map((filter) => {
        const texture = createTexture(null, width, height);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
        const framebuffer = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
        const { COLOR_ATTACHMENT0, TEXTURE_2D } = gl;
        gl.framebufferTexture2D(gl.FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0);
        return { texture, framebuffer };
      });
      const depth = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, depth);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, width, height);
      gl.bindFramebuffer(gl.FRAMEBUFFER, sharp.framebuffer);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, depth);
      return { width, height, sharp, back, front, depth };
    }

    function deleteLayers({ sharp, back, front, depth }) {
      for (const { texture, framebuffer } of [sharp, back, front]) {
        gl.deleteTexture(texture);
        gl.deleteFramebuffer(framebuffer);
      }
      gl.deleteRenderbuffer(depth);
    }

    function uploadSurroundings({ radius, fade, overlap, points, coordinates, triangles, image }) {
      return {
        border: radius[0],
        distances: [fade, ...radius],
        overlap,
        count: triangles.length,
        points: createBuffer(gl.ARRAY_BUFFER, points),
        coordinates: createBuffer(gl.ARRAY_BUFFER, coordinates),
        triangles: createBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles),
        texture: createTexture(image),
      };
    }

    function upload(patch) {
      const points = createBuffer(gl.ARRAY_BUFFER, patch.points);
      const triangles = gl.createBuffer();
      const { terrain, wall } = patch;
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
      const size = terrain.byteLength + wall.byteLength;
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, size, gl.STATIC_DRAW);
      gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER, 0, terrain);
      gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER, terrain.byteLength, wall);

      const texture = createTexture(patch.image);
      const isPowerOfTwo = (patch.image.width & (patch.image.width - 1)) === 0;
      if (isVersion2 || isPowerOfTwo) {
        gl.generateMipmap(gl.TEXTURE_2D);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
        // the ground is seen at a flat angle, which would be blurry otherwise
        const anisotropy = gl.getExtension("EXT_texture_filter_anisotropic");
        if (anisotropy) {
          const limit = gl.getParameter(anisotropy.MAX_TEXTURE_MAX_ANISOTROPY_EXT);
          const parameter = anisotropy.TEXTURE_MAX_ANISOTROPY_EXT;
          gl.texParameterf(gl.TEXTURE_2D, parameter, Math.min(limit, 8));
        }
      }
      return { patch, points, triangles, texture };
    }

    /** Selects a program, and passes on what they have in common. */
    function use({ program, uniforms }, camera, { right, up, forward }) {
      gl.useProgram(program);
      // The others may have more attributes. If they were still enabled after deleting their
      // buffers, nothing would be drawn anymore.
      gl.disableVertexAttribArray(0);
      gl.disableVertexAttribArray(1);
      gl.uniform3fv(uniforms.right, right);
      gl.uniform3fv(uniforms.up, up);
      gl.uniform3fv(uniforms.forward, forward);
      gl.uniform2fv(uniforms.extent, camera.extent);
      gl.uniform1f(uniforms.shift, camera.shift);
      gl.uniform1f(uniforms.distance, camera.distance);
      gl.uniform1f(uniforms.target, camera.target);
    }

    /** Uses the numbers in a buffer for an attribute, `size` of them for each point. */
    function setAttribute({ program }, name, buffer, size) {
      const location = gl.getAttribLocation(program, name);
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.enableVertexAttribArray(location);
      gl.vertexAttribPointer(location, size, gl.FLOAT, false, 0, 0);
    }

    let uploads = [];
    /** Older decks do not contain any. */
    let surroundings = null;
    let layers = null;
    const blurSamples = new Float32Array(BLUR_SAMPLES.flat());
    let sun = null;
    /** The heights, to find out if the sun is hidden. */
    let ground = null;

    /** Selects a program that covers the whole picture. */
    function useEverywhere(selected) {
      gl.useProgram(selected.program);
      gl.disableVertexAttribArray(0);
      gl.disableVertexAttribArray(1);
      setAttribute(selected, "position", everything, 2);
      return selected.uniforms;
    }

    /** Draws the outer part of the terrain, either on a layer or on the picture. */
    function drawEdge(camera, axes, isLayer) {
      use(edgeProgram, camera, axes);
      const { uniforms } = edgeProgram;
      gl.uniform3fv(uniforms.distances, surroundings.distances);
      gl.uniform1f(uniforms.overlap, surroundings.overlap);
      gl.uniform1f(uniforms.border, surroundings.border);
      gl.uniform3fv(uniforms.sun, sun);
      gl.uniform1i(uniforms.isFront, 1);
      gl.uniform1i(uniforms.isLayer, isLayer ? 1 : 0);
      gl.uniform1i(uniforms.blurredImage, 1);
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, surroundings.texture);
      gl.activeTexture(gl.TEXTURE0);
      for (const { patch, points, triangles, texture } of uploads) {
        gl.uniform1f(uniforms.radius, patch.radius);
        gl.bindTexture(gl.TEXTURE_2D, texture);
        setAttribute(edgeProgram, "point", points, 3);
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
        // The wall fills small gaps between the terrain and its surroundings. They are not
        // visible if it has the colors of the terrain above it.
        const count = patch.terrain.length - patch.innerCount + patch.wall.length;
        gl.drawElements(gl.TRIANGLES, count, gl.UNSIGNED_INT, 4 * patch.innerCount);
      }
    }

    /** Draws the surroundings on the layer behind the terrain or in front of it. */
    function drawLayer(camera, axes, isFront) {
      const { width, height, sharp, back, front } = layers;
      gl.bindFramebuffer(gl.FRAMEBUFFER, sharp.framebuffer);
      gl.viewport(0, 0, width, height);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      if (isFront) drawEdge(camera, axes, true);
      use(surroundingsProgram, camera, axes);
      const { uniforms } = surroundingsProgram;
      gl.uniform1f(uniforms.radius, uploads[0].patch.radius);
      gl.uniform1f(uniforms.border, surroundings.border);
      gl.uniform1i(uniforms.isFront, isFront ? 1 : 0);
      gl.uniform3fv(uniforms.sun, sun);
      gl.bindTexture(gl.TEXTURE_2D, surroundings.texture);
      setAttribute(surroundingsProgram, "point", surroundings.points, 4);
      setAttribute(surroundingsProgram, "coordinate", surroundings.coordinates, 2);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, surroundings.triangles);
      gl.drawElements(gl.TRIANGLES, surroundings.count, gl.UNSIGNED_INT, 0);

      gl.bindFramebuffer(gl.FRAMEBUFFER, (isFront ? front : back).framebuffer);
      gl.disable(gl.DEPTH_TEST);
      const blurUniforms = useEverywhere(blurProgram);
      gl.uniform2f(blurUniforms.size, width, height);
      gl.uniform3fv(blurUniforms["samples[0]"], blurSamples);
      gl.uniform1i(blurUniforms.isFront, isFront ? 1 : 0);
      gl.bindTexture(gl.TEXTURE_2D, sharp.texture);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.enable(gl.DEPTH_TEST);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    }

    function drawFlare(camera, axes) {
      const flare = findFlare(ground, camera, axes, sun);
      if (!flare) return;
      const uniforms = useEverywhere(flareProgram);
      gl.uniform2fv(uniforms.sunPlace, flare.place);
      gl.uniform1f(uniforms.strength, flare.strength);
      gl.uniform1f(uniforms.aspect, canvas.width / canvas.height);
      gl.disable(gl.DEPTH_TEST);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_COLOR); // bright colors do not get much brighter
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.disable(gl.BLEND);
      gl.enable(gl.DEPTH_TEST);
    }

    return {
      frameTime: hasGpu ? FRAME_TIME : FRAME_TIME_WITHOUT_GPU,
      /** Replaces everything that is visible. */
      setMountain(mountain) {
        for (const old of surroundings ? [...uploads, surroundings] : uploads) {
          gl.deleteBuffer(old.points);
          gl.deleteBuffer(old.triangles);
          if (old.coordinates) gl.deleteBuffer(old.coordinates);
          gl.deleteTexture(old.texture);
        }
        uploads = mountain.patches.map(upload);
        surroundings = mountain.surroundings && uploadSurroundings(mountain.surroundings);
        const [azimuth, elevation] = mountain.sun;
        sun = cameraAxes(azimuth, -elevation / SUN_SCALE).forward;
        ground = mountain.ground;
      },
      draw(camera, heading) {
        const axes = cameraAxes(heading, camera.elevation);
        if (surroundings) {
          const height = Math.round((LAYER.width * canvas.height) / canvas.width);
          if (layers && layers.height !== height) {
            deleteLayers(layers);
            layers = null;
          }
          layers = layers || createLayers(LAYER.width, height);
          drawLayer(camera, axes, false);
          drawLayer(camera, axes, true);
        }
        gl.viewport(0, 0, canvas.width, canvas.height);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        use(terrainProgram, camera, axes);
        const { uniforms } = terrainProgram;
        for (const { patch, points, triangles, texture } of uploads) {
          gl.uniform1f(uniforms.radius, patch.radius);
          gl.uniform1f(uniforms.bottom, patch.bottom);
          gl.uniform1f(uniforms.top, patch.top);
          gl.bindTexture(gl.TEXTURE_2D, texture);
          setAttribute(terrainProgram, "point", points, 3);
          gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
          const { terrain, wall, innerCount } = patch;
          gl.uniform1i(uniforms.isWall, 0);
          gl.drawElements(gl.TRIANGLES, innerCount, gl.UNSIGNED_INT, 0);
          if (!surroundings) {
            gl.uniform1i(uniforms.isWall, 1);
            gl.drawElements(gl.TRIANGLES, wall.length, gl.UNSIGNED_INT, terrain.byteLength);
          }
        }
        if (surroundings) drawEdge(camera, axes, false);

        // this comes last, so nothing has to be drawn where it is hidden
        use(skyProgram, camera, axes);
        gl.uniform3fv(skyProgram.uniforms.sun, sun);
        gl.uniform1i(skyProgram.uniforms.hasLayer, surroundings ? 1 : 0);
        gl.bindTexture(gl.TEXTURE_2D, surroundings ? layers.back.texture : null);
        setAttribute(skyProgram, "position", everything, 2);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        if (surroundings) {
          useEverywhere(layerProgram);
          gl.bindTexture(gl.TEXTURE_2D, layers.front.texture);
          gl.disable(gl.DEPTH_TEST);
          gl.enable(gl.BLEND);
          gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
          gl.drawArrays(gl.TRIANGLES, 0, 3);
          gl.disable(gl.BLEND);
          gl.enable(gl.DEPTH_TEST);
        }
        drawFlare(camera, axes);
      },
    };
  }

  // --- compass ---------------------------------------------------------------------------

  /** Its diameter and its distance from the edges, relative to the width of the picture. */
  const COMPASS = { size: 0.09, margin: 0.02 };

  /** Its left, upper, right and lower edge in a picture of the given width. */
  function compassArea(width) {
    const { size, margin } = COMPASS;
    return [1 - margin - size, margin, 1 - margin, margin + size].map((edge) => edge * width);
  }

  /**
   * Shows where the north is on a map whose top is where the camera looks to. The picture
   * contains the same one, see src/compass.rs.
   *
   * The styles are not in card.css, because AnkiDroid still uses the old ones for a while when
   * a newer deck was imported.
   */
  function createCompass() {
    const element = document.createElement("div");
    element.className = "compass";
    element.style.cssText = `position: absolute; top: 0; right: 0; pointer-events: none;
      width: ${100 * COMPASS.size}%; margin: ${100 * COMPASS.margin}%`;
    element.innerHTML = `
      <svg viewBox="-1 -1 2 2" style="display: block; overflow: visible">
        <circle r="1" fill="#0d1b2a" fill-opacity="0.45" />
        <g>
          <path d="M 0 -0.42 L 0.2 0.17 H -0.2 Z" fill="#e8402f" />
          <path d="M 0 0.76 L 0.2 0.17 H -0.2 Z" fill="#fff" />
        </g>
        <path
          d="M -0.11 0.15 V -0.15 L 0.11 0.15 V -0.15"
          fill="none" stroke="#fff" stroke-width="0.09" stroke-linecap="square"
        />
      </svg>`;
    const needle = element.querySelector("g");
    const letter = element.querySelector("svg > path");
    return {
      element,
      hide() {
        element.style.visibility = "hidden";
      },
      show(heading) {
        const h = (heading * Math.PI) / 180;
        const [x, y] = [-0.68 * Math.sin(h), -0.68 * Math.cos(h)];
        needle.setAttribute("transform", `rotate(${-heading})`);
        letter.setAttribute("transform", `translate(${x} ${y})`); // always upright
        element.style.visibility = "visible";
      },
    };
  }

  // --- motion ----------------------------------------------------------------------------

  /**
   * The view at a given time. It either turns at a constant speed, or slows down until it
   * stops.
   */
  function viewAt({ time, heading, elevation, speed, isAutomatic }, now) {
    const seconds = (now - time) / 1000;
    const t = Math.min(seconds / GLIDE_TIME, 1);
    const angle = speed * (isAutomatic ? seconds : GLIDE_TIME * (t - (t * t) / 2));
    const isMoving = isAutomatic || (speed !== 0 && t < 1);
    return { heading: heading + angle, elevation, isAutomatic, isMoving };
  }

  /**
   * Decides from where to look at the mountain. It turns automatically, until somebody swipes
   * sideways over the element. Swiping up or down tilts it. Calls `onChange` whenever
   * something happens.
   */
  function createMotion(element, onChange) {
    const STORAGE_KEY = "swissMountainsMotion";
    /** What happened last, see viewAt(). */
    let state = null;
    /** The finger on the element, or the mouse while its button is pressed. */
    let swipe = null;

    // Without this, the browser would scroll the page instead. It is not in card.css, because
    // AnkiDroid still uses the old styles for a while when a newer deck was imported.
    element.style.touchAction = "pinch-zoom";
    element.style.webkitUserSelect = "none";
    element.style.userSelect = "none";

    /** Continues from the current view. It stands still unless there is a new speed. */
    function change(values) {
      const time = Date.now();
      const { heading, elevation } = viewAt(state, time);
      state = { ...state, time, heading, elevation, speed: 0, isAutomatic: false, ...values };
      onChange();
    }

    /** The answer continues with the same view, but the page may be reloaded before. */
    function store() {
      try {
        sessionStorage.setItem(STORAGE_KEY, JSON.stringify(state));
      } catch (error) {
        // not available everywhere
      }
    }

    function restore() {
      try {
        return JSON.parse(sessionStorage.getItem(STORAGE_KEY));
      } catch (error) {
        return null;
      }
    }

    element.addEventListener("pointerdown", (event) => {
      release(event); // the browser zooms if there is a second finger
      if (!event.isPrimary || event.button !== 0) return;
      element.setPointerCapture(event.pointerId);
      swipe = {
        pointerId: event.pointerId,
        x: event.clientX,
        y: event.clientY,
        axis: null,
        headings: [],
        wasAutomatic: state.isAutomatic,
      };
      // Hold the mountain. But this may only be a tap, which Anki can use to show the answer.
      // So this is not stored, and Anki gets to see it.
      change({});
      element.classList.remove("tappable");
    });

    element.addEventListener("pointermove", (event) => {
      if (!swipe || event.pointerId !== swipe.pointerId) return;
      const x = event.clientX - swipe.x;
      const y = event.clientY - swipe.y;
      // not clientWidth, which has another unit than the events if the page is zoomed
      const degrees = DEGREES_PER_WIDTH / element.getBoundingClientRect().width;
      if (!swipe.axis) {
        if (Math.hypot(x, y) < MIN_SWIPE) return;
        // Only one of them at a time. Thumbs move in an arc, which would always tilt the
        // mountain while turning it.
        swipe.axis = Math.abs(x) > Math.abs(y) ? "x" : "y";
        // so that AnkiDroid does not use it as a gesture, e.g. to answer the card
        element.classList.add("tappable");
      } else if (swipe.axis === "x") {
        change({ heading: state.heading + x * degrees });
      } else {
        const [lowest, highest] = ELEVATION_RANGE;
        const elevation = Math.min(Math.max(state.elevation + y * degrees, lowest), highest);
        change({ elevation });
      }
      swipe.x = event.clientX;
      swipe.y = event.clientY;
      swipe.headings.push({ time: event.timeStamp, heading: state.heading });
      store();
    });

    for (const type of ["pointerup", "pointercancel"]) {
      element.addEventListener(type, (event) => {
        if (swipe && event.pointerId === swipe.pointerId) release(event);
      });
    }

    function release({ type, timeStamp }) {
      if (!swipe) return;
      const { axis, headings, wasAutomatic } = swipe;
      swipe = null;
      if (axis === "x" && type === "pointerup") {
        // continue with the average speed of the last 0.1 s
        const start = headings.find(({ time }) => timeStamp - time < 100);
        if (!start) return;
        const seconds = Math.max(timeStamp - start.time, 1) / 1000;
        change({ speed: (state.heading - start.heading) / seconds });
      } else if (wasAutomatic) {
        change({ speed: -DEGREES_PER_SECOND, isAutomatic: true });
      }
      store();
    }

    return {
      getView: () => viewAt(state, Date.now()),
      /** Starts from the beginning, or continues with the view of the question. */
      start(name) {
        swipe = null;
        const last = isAnswer() ? restore() : null;
        if (last && last.name === name) {
          state = last;
          return;
        }
        state = {
          name,
          time: Date.now(),
          heading: START_HEADING,
          elevation: CAMERA.elevation,
          speed: -DEGREES_PER_SECOND,
          isAutomatic: true,
        };
        store();
      },
    };
  }

  // --- names -----------------------------------------------------------------------------

  /**
   * Position of a point in the picture, from -1 (left, bottom) to 1 (right, top), and its
   * distance. This is the same calculation as in the vertex shader.
   */
  function project(camera, { right, up, forward }, [x, y, z]) {
    const dot = (axis) => axis[0] * x + axis[1] * y + axis[2] * (z - camera.target);
    const depth = dot(forward) + camera.distance;
    return [
      dot(right) / depth / camera.extent[0],
      (dot(up) / depth - camera.shift) / camera.extent[1],
      depth,
    ];
  }

  /** Whether a summit is not visible, because there is terrain in front of it. */
  function isHidden(ground, camera, axes, point) {
    const { points, grid, radius } = ground;
    const cell = (2 * radius) / grid;
    const column = Math.floor((radius + point[0]) / cell);
    const row = Math.floor((radius - point[1]) / cell);
    // next to the national border, the terrain can be missing
    if (!(points[3 * (row * grid + column) + 2] > 0)) return true;
    return isBehindTerrain(ground, camera, axes, point);
  }

  /** Whether there is terrain between the camera and a point. */
  function isBehindTerrain({ points, grid, radius }, camera, { forward }, [x, y, z]) {
    const cell = (2 * radius) / grid;
    let column = (radius + x) / cell;
    let row = (radius - y) / cell;
    let height = z;
    const ground = () => points[3 * (Math.floor(row) * grid + Math.floor(column)) + 2];

    // Follow the line of sight towards the camera. Every second cell is enough.
    const east = -camera.distance * forward[0] - x;
    const north = -camera.distance * forward[1] - y;
    const up = camera.target - camera.distance * forward[2] - z;
    const steps = Math.hypot(east, north) / (2 * cell);
    const columnStep = east / cell / steps;
    const rowStep = -north / cell / steps;
    const heightStep = up / steps;
    while (height < camera.highest || heightStep < 0) {
      column += columnStep;
      row += rowStep;
      height += heightStep;
      if (column < 0 || column >= grid || row < 0 || row >= grid) return false;
      if (ground() > height) return true;
    }
    return false; // there is nothing higher
  }

  /**
   * Where the sun is in the picture, and how strong its reflections in the lens are, from 0 to 1.
   * Returns null if there are none, because it is hidden or outside of the picture.
   */
  function findFlare(ground, camera, axes, sun) {
    const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    const depth = dot(sun, axes.forward);
    if (depth <= 0) return null;
    const place = [
      dot(sun, axes.right) / depth / camera.extent[0],
      (dot(sun, axes.up) / depth - camera.shift) / camera.extent[1],
    ];
    const edge = Math.max(Math.abs(place[0]), Math.abs(place[1]));
    const inside = Math.min(Math.max((1.05 - edge) / 0.25, 0), 1);
    if (inside === 0) return null;

    // Several points on the sun, so that it disappears gradually behind a mountain.
    const COUNT = 9;
    const reach = 0.98 * (1 - 3 / ground.grid) * ground.radius;
    const start = axes.forward.map((value) => -camera.distance * value);
    let visible = 0;
    for (let i = 0; i < COUNT; i++) {
      const offset = (((i + 0.5) / COUNT - 0.5) * 2 * Math.PI) / 180; // 2 degrees in total
      const [x, y, z] = [sun[0], sun[1], sun[2] + offset];
      // where the line of sight leaves the terrain on the other side
      const [a, b] = [x * x + y * y, start[0] * x + start[1] * y];
      const root = b * b - a * (start[0] * start[0] + start[1] * start[1] - reach * reach);
      const t = (Math.sqrt(Math.max(root, 0)) - b) / a;
      const end = [start[0] + t * x, start[1] + t * y, camera.target + start[2] + t * z];
      if (root <= 0 || !isBehindTerrain(ground, camera, axes, end)) visible++;
    }
    return visible > 0 ? { place, strength: (inside * visible) / COUNT } : null;
  }

  /**
   * Finds a place for the label on top of a line, which ends at the summit [x, y]. It can
   * move to the side to avoid the obstacles, as long as it still touches the line.
   *
   * Obstacles are areas [left, top, right, bottom]. Labels, but not their lines, keep some
   * extra distance if there is a fifth value. Returns the position of the left edge, or null
   * if there is not enough space.
   */
  function placeLabel([x, y], top, [labelWidth, labelHeight], obstacles, width) {
    /** Space around labels and lines in pixels. */
    const margin = 5;
    let start = 0;
    let end = width;
    for (const [left, upper, right, lower, extra = 0] of obstacles) {
      if (lower + margin < top || upper - margin > y) continue;
      if (left - margin < x && right + margin > x) return null; // it is on the line
      if (upper - margin > top + labelHeight) continue; // it is only next to the line
      if (right < x) start = Math.max(start, Math.min(right + margin + extra, x));
      else end = Math.min(end, Math.max(left - margin - extra, x));
    }
    if (end - start < labelWidth) return null;
    return Math.max(start, Math.min(x - labelWidth / 2, end - labelWidth));
  }

  /**
   * Replaces everything that is true for less than `minimum` items in a row by false. The
   * end of the list is connected to its start.
   */
  function dropShort(list, minimum) {
    const at = (index) => list[(index + list.length) % list.length];
    return list.map((value, index) => {
      if (!value) return false;
      let length = 1;
      for (let i = index - 1; length < minimum && at(i); i--) length++;
      for (let i = index + 1; length < minimum && at(i); i++) length++;
      return length >= minimum;
    });
  }

  /**
   * How the pins look. This is not part of card.css, as AnkiDroid still uses the old version
   * of it for a while after importing a newer deck. Without these styles, the question would
   * contain all names in plain text.
   */
  const PIN_STYLES = `
    .pins {
      position: absolute;
      top: 0;
      left: 0;
      width: 100%;
      height: 100%;
      overflow: hidden;
      font-size: clamp(11px, min(1.5vw, 1.65vh), 15px);
      /* high contrast modes would make the name visible */
      forced-color-adjust: none;
      pointer-events: none;
      -webkit-user-select: none;
      user-select: none;
    }
    .mountain:not(.live) .pins {
      visibility: hidden;
    }
    .pin {
      position: absolute;
      top: 0;
      left: 0;
      transition: opacity 0.3s;
      will-change: transform;
    }
    .pin.faded, .pins:not(.revealed) .pin:not(.guess) {
      opacity: 0;
    }

    /* A pin consists of a line, a dot on the summit and a label. There can be snow behind
       them, on which they would not be visible without the dark outline. */
    .pin::before, .pin::after, .pin-label {
      position: absolute;
      background: white;
      box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.55);
    }
    .pin::before {
      content: "";
      bottom: 0;
      left: -1px;
      width: 2px;
      height: var(--line);
    }
    .pin::after {
      content: "";
      top: -0.25em;
      left: -0.25em;
      width: 0.5em;
      height: 0.5em;
      border-radius: 50%;
    }
    .pin-label {
      top: 0;
      left: 0;
      z-index: 1;
      padding: 0.15em 0.5em;
      border-radius: 2px;
      color: #1c1c20;
      line-height: 1.35;
      white-space: nowrap;
      transition: color 0.3s, text-shadow 0.3s;
      will-change: transform;
    }

    /* If the peak to guess is behind another one, it does not disappear. */
    .pin.guess {
      z-index: 1;
      font-size: 1.15em;
      font-weight: bold;
    }
    .pin.guess.faded {
      opacity: 0.4;
    }
    .pin.guess::after {
      background: #e3142b;
      box-shadow: 0 0 0 1.5px white, 0 0 0 2.5px rgba(0, 0, 0, 0.55);
    }
    /* Only the shadow of the name is visible. A filter sometimes stayed after the click. */
    .pins:not(.revealed) .guess .pin-label {
      color: transparent;
      text-shadow: 0 0 0.7em #1c1c20;
    }
    /* larger than the label, to be easier to hit on a phone */
    .guess a {
      position: absolute;
      top: -0.5em;
      right: -1em;
      bottom: -1em;
      left: -1em;
      pointer-events: auto;
      touch-action: pinch-zoom; /* the same as for the canvas */
    }
    .revealed .guess a {
      display: none;
    }`;

  /**
   * Labels the peaks with pins, which are html elements on top of the canvas.
   *
   * The first peak is the one to guess. Its name is blurred, and the others are missing,
   * until it gets revealed. They have to be ordered by importance, as labels are only shown
   * if there is enough space next to the more important ones.
   */
  function createPins(peaks, terrain, canvas) {
    /** Length of the lines, as a part of the height of the picture. */
    const LINE = 0.05;
    /**
     * How far the dots hover above the summits, as a part of the height of the label. On the
     * summit, they would hide the shape of the peak. This is even more important for the one
     * to guess, so its dot is further up.
     */
    const HOVER = 0.3;
    const HOVER_GUESS = 0.5;
    /**
     * For this many directions, it is decided in advance which labels are visible. The
     * following durations are numbers of directions as well, 5 of them take a second.
     */
    const DIRECTIONS = 180;
    /** Labels that would disappear earlier than this are not shown at all. */
    const MIN_VISIBLE = 10;
    /** Labels stay if a summit is hidden for less than this. */
    const MIN_HIDDEN = 3;
    /** Labels start to disappear this long before there is no space for them. */
    const FADE = 2;
    /** How far labels can move to the side from one direction to the next, in pixels. */
    const MAX_MOVE = 15;

    const element = document.createElement("div");
    element.className = "pins";
    const styles = document.createElement("style");
    styles.textContent = PIN_STYLES;
    element.appendChild(styles);
    const pins = peaks.map(({ name, position }, index) => {
      const pin = document.createElement("div");
      const isGuess = index === 0;
      pin.className = isGuess ? "pin guess faded" : "pin faded";
      const label = document.createElement("div");
      label.className = "pin-label";
      label.textContent = name;
      pin.appendChild(label);
      element.appendChild(pin);
      return { element: pin, label, position, isGuess, isShown: false, left: 0 };
    });

    let isRevealed = false;
    const getVisiblePins = () => (isRevealed ? pins : pins.slice(0, 1));
    /** The last arguments of `update`. */
    let last = [];

    /**
     * Returns the position of a summit in the picture, and of the top left corner of its
     * label. `left` is null if there is no space for it.
     */
    function locate(pin, { camera, axes, width, height, obstacles }) {
      const [relativeX, relativeY] = project(camera, axes, pin.position);
      const x = ((1 + relativeX) / 2) * width;
      const y = ((1 - relativeY) / 2) * height;
      const [labelWidth, labelHeight] = pin.size;
      if (pin.isGuess) {
        // Always at the top, which leaves the space below for the others. As it does not
        // move, it can be on whole pixels, where text is sharper.
        const [top, left] = [0.015 * height, x - labelWidth / 2].map(Math.round);
        return { x, y, top, left };
      }
      const top = Math.max(0, y - LINE * height - labelHeight);
      return { x, y, top, left: placeLabel([x, y], top, pin.size, obstacles, width) };
    }

    /** Reserves the space of a label and its line. */
    function addObstacles({ obstacles }, { size, isGuess }, { x, y, top, left }) {
      const [width, height] = size;
      const dot = isGuess ? height / 6 : 0; // the red one is larger, and further up
      obstacles.push([left, top, left + width, top + height], [x, top, x, y, dot]);
    }

    /**
     * Decides for all directions which labels are visible. Doing this in advance allows to
     * leave out those that would only appear for a moment.
     */
    function plan(camera, width, height) {
      const views = [];
      for (let i = 0; i < DIRECTIONS; i++) {
        const axes = cameraAxes((360 * i) / DIRECTIONS, camera.elevation);
        views.push({ camera, axes, width, height, obstacles: [compassArea(width)] });
      }
      for (const pin of getVisiblePins()) {
        const { label, position } = pin;
        pin.size = [label.offsetWidth, label.offsetHeight];
        if (pin.elevation !== camera.elevation) {
          // this does not depend on the size of the picture
          const hidden = views.map(({ axes }) => isHidden(terrain, camera, axes, position));
          pin.hidden = dropShort(hidden, MIN_HIDDEN);
          pin.elevation = camera.elevation;
        }
        const places = views.map((view) => locate(pin, view));
        if (pin.isGuess) {
          pin.visible = pin.hidden.map((value) => !value);
        } else {
          // relative to the summit
          const leftAt = (i) => {
            const { x, left } = places[(i + DIRECTIONS) % DIRECTIONS];
            return left === null ? NaN : left - x;
          };
          // If a label would have to jump, it is about to cross another one.
          const canStay = (i) => Math.abs(leftAt(i + 1) - leftAt(i)) <= MAX_MOVE;
          const visible = pin.hidden.map((value, i) => {
            for (let j = i - FADE; j < i + FADE; j++) if (!canStay(j)) return false;
            return !value;
          });
          pin.visible = dropShort(visible, MIN_VISIBLE);
        }
        views.forEach((view, i) => {
          if (pin.isGuess || pin.visible[i]) addObstacles(view, pin, places[i]);
        });
      }
    }

    /** Moves the pins to where the peaks are in a picture of the given size. */
    function update(camera, heading, width, height) {
      const [lastCamera, lastHeading, lastWidth, lastHeight] = last;
      const isResized = width !== lastWidth || height !== lastHeight;
      if (camera !== lastCamera || isResized) plan(camera, width, height);
      last = [camera, heading, width, height];

      const turns = heading / 360;
      const direction = Math.round((turns - Math.floor(turns)) * DIRECTIONS) % DIRECTIONS;
      let maxMove = Infinity;
      if (!isResized) {
        const turned = Math.abs(heading - lastHeading);
        const tilted = Math.abs(camera.elevation - lastCamera.elevation);
        maxMove = (MAX_MOVE * (turned + tilted) * DIRECTIONS) / 360;
      }
      const axes = cameraAxes(heading, camera.elevation);
      const view = { camera, axes, width, height, obstacles: [compassArea(width)] };
      // rounded, as every tiny difference would be some work for the browser
      const translate = (x, y) => `translate(${x.toFixed(2)}px, ${y.toFixed(2)}px)`;
      for (const pin of getVisiblePins()) {
        const { x, y, top, left } = locate(pin, view);
        if (left !== null) {
          // relative to the summit
          const target = left - x;
          // When others appear next to a label, it should not jump to the side.
          const move = pin.isShown ? maxMove : Infinity;
          pin.left = Math.max(pin.left - move, Math.min(target, pin.left + move));
        }
        pin.isShown = pin.visible[direction];
        pin.element.classList.toggle("faded", !pin.isShown);
        const labelHeight = pin.size[1];
        const space = Math.max(0, y - top - labelHeight);
        // When the mountain is tilted, there may be less space. Half of it is for the line.
        const hover = Math.min((pin.isGuess ? HOVER_GUESS : HOVER) * labelHeight, space / 2);
        pin.element.style.transform = translate(x, y - hover);
        pin.label.style.transform = translate(pin.left, top - y + hover);
        // slightly longer than necessary, so that there is no gap below the label
        const line = Math.ceil(space - hover) + 1;
        pin.element.style.setProperty("--line", `${line}px`);
        if (pin.isGuess || pin.isShown) {
          addObstacles(view, pin, { x, y, top, left: x + pin.left });
        }
      }
    }

    /** Shows or hides the names. */
    function reveal(newValue) {
      if (newValue === isRevealed) return;
      isRevealed = newValue;
      element.classList.toggle("revealed", isRevealed);
      const view = last;
      last = []; // to plan everything again
      if (view.length) update(...view);
    }

    if (pins.length > 0) {
      // Taps can also be a gesture, e.g. to turn the card. A link is the only element for
      // which this is not the case in all versions of AnkiDroid and AnkiMobile.
      const link = document.createElement("a");
      link.href = "#";
      link.draggable = false;
      link.onclick = (event) => {
        event.preventDefault();
        reveal(true);
      };
      // Swipes can start here as well. They are handed over to the canvas, which then also
      // receives everything that follows.
      let start = null;
      link.onpointerdown = (event) => (start = event);
      link.onpointerup = () => (start = null);
      link.onpointermove = ({ clientX, clientY }) => {
        if (!start || Math.hypot(clientX - start.clientX, clientY - start.clientY) < MIN_SWIPE) {
          return;
        }
        canvas.dispatchEvent(new PointerEvent("pointerdown", start));
        start = null;
      };
      pins[0].label.appendChild(link);
    }
    return { element, update, reveal };
  }

  // --- viewer ----------------------------------------------------------------------------

  function loadImage(url) {
    return new Promise((resolve, reject) => {
      const image = new Image();
      image.onload = () => resolve(image);
      image.onerror = () => reject(new Error("could not load an image"));
      image.src = url;
    });
  }

  /** Runs the script with the given name and returns the scene it contains. */
  function loadScene(name) {
    return new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.onload = () => {
        // The event directly follows the execution, so this can not be the scene of
        // another file, even if several are loading.
        const scene = window.swissMountainsScene;
        delete window.swissMountainsScene;
        script.remove();
        if (!scene || scene.version !== FORMAT_VERSION) {
          reject(new Error(`${name} has an unknown format`));
        } else {
          resolve(scene);
        }
      };
      script.onerror = () => {
        script.remove();
        reject(new Error(`could not load ${name}`));
      };
      script.src = name;
      document.head.appendChild(script);
    });
  }

  async function loadMountain(name, canvas) {
    const scene = await loadScene(name);
    const patches = await Promise.all(
      scene.patches.map(async (patch) => {
        const mesh = createMesh(patch);
        return {
          ...mesh,
          outline: findOutline(mesh, patch.radius),
          // the part that does not turn into the surroundings
          innerCount: moveEdge(mesh, scene.surroundings ? scene.surroundings.fade : Infinity),
          radius: patch.radius,
          image: await loadImage(patch.texture),
        };
      }),
    );
    const [{ points }] = patches;
    const [{ grid, radius }] = scene.patches;
    const { surroundings, sun } = scene;
    return {
      patches,
      // older decks do not contain any peaks, surroundings or the sun
      pins: createPins(scene.peaks || [], { points, grid, radius }, canvas),
      ground: { points, grid, radius },
      surroundings: surroundings && {
        ...createSurroundings(surroundings),
        radius: surroundings.radius,
        fade: surroundings.fade,
        overlap: surroundings.overlap,
        image: await loadImage(surroundings.image),
      },
      sun: sun || DEFAULT_SUN,
    };
  }

  /**
   * There is only one viewer per page, which moves from card to card. Browsers limit the
   * number of WebGL contexts, and creating a new one for every card would leave the old
   * ones behind.
   */
  function createViewer() {
    const canvas = document.createElement("canvas");
    const motion = createMotion(canvas, start);
    const compass = createCompass();
    let renderer = createRenderer(canvas);
    /** The current mountain. */
    let name = null;
    let mountain = null;
    let camera = null;
    let lastFrame = 0;
    let isRunning = false;

    canvas.addEventListener("webglcontextlost", (event) => {
      // happens on phones when switching to another app
      event.preventDefault();
      renderer = null;
      compass.hide();
      if (canvas.parentElement) canvas.parentElement.classList.remove("live");
    });
    canvas.addEventListener("webglcontextrestored", () => {
      renderer = createRenderer(canvas);
      if (renderer && mountain) renderer.setMountain(mountain);
      start();
    });
    window.addEventListener("resize", start); // it may stand still

    /** Returns false if the canvas is not visible. */
    function updateCamera(elevation) {
      const ratio = Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO);
      const width = Math.round(canvas.clientWidth * ratio);
      const height = Math.round(canvas.clientHeight * ratio);
      if (!width || !height) return false;
      const isResized = canvas.width !== width || canvas.height !== height;
      if (camera && camera.elevation === elevation && !isResized) return true;
      if (isResized) {
        canvas.width = width;
        canvas.height = height;
      }
      const [{ outline, radius }] = mountain.patches;
      camera = fitCamera(outline, radius, width / height, elevation);
      return true;
    }

    function frame(now) {
      // Stop if the card is gone or was replaced by the picture.
      if (!canvas.isConnected || !renderer || !mountain) {
        isRunning = false;
        return;
      }
      const { heading, elevation, isAutomatic, isMoving } = motion.getView();
      // follow the finger as closely as possible
      const frameTime = isAutomatic ? renderer.frameTime : 0;
      if (now - lastFrame >= frameTime && updateCamera(elevation)) {
        lastFrame = now;
        renderer.draw(camera, heading);
        mountain.pins.update(camera, heading, canvas.clientWidth, canvas.clientHeight);
        compass.show(heading);
        canvas.parentElement.classList.add("live");
        isRunning = isMoving; // otherwise, there is nothing to do until the next swipe
      }
      if (isRunning) requestAnimationFrame(frame);
    }

    function start() {
      if (isRunning) return;
      isRunning = true;
      requestAnimationFrame(frame);
    }

    /** Resolves when the current mountain is ready. */
    let loading = Promise.resolve();

    function load(newName) {
      name = newName;
      mountain = null;
      loading = loadMountain(newName, canvas).then(
        (newMountain) => {
          // The next card may already be visible.
          if (name !== newName) return;
          mountain = newMountain;
          camera = null;
          if (renderer) renderer.setMountain(mountain);
        },
        (error) => {
          if (name === newName) name = null; // so that it can be tried again
          throw error;
        },
      );
    }

    return {
      /** Shows the terrain with the given name in the element. */
      async show(container, newName) {
        if (!renderer) return;
        // It may still be loading if the same card is shown twice in a row, which Anki does
        // for the first one. So this always has to wait, even if there is nothing to load.
        if (newName !== name) load(newName);
        await loading;
        if (name !== newName || !container.isConnected) return;
        container.appendChild(canvas);
        container.appendChild(mountain.pins.element);
        mountain.pins.reveal(isAnswer());
        // the picture already contains one, which stays visible until the first frame
        compass.hide();
        container.appendChild(compass.element);
        motion.start(newName);
        lastFrame = -Infinity;
        start();
      },
    };
  }

  /** Whether this is the back of the card. */
  function isAnswer() {
    return document.getElementById("answer") !== null;
  }

  if (typeof module !== "undefined") {
    // for tests
    module.exports = {
      decodeHeights,
      createMesh,
      createSurroundings,
      findFlare,
      fitCamera,
      findOutline,
      cameraAxes,
      viewAt,
      project,
      isHidden,
      placeLabel,
      dropShort,
    };
    return;
  }

  const container = document.querySelector(".mountain");
  const source = container && container.querySelector("source");
  if (source) {
    const viewer = window.swissMountainsViewer || createViewer();
    window.swissMountainsViewer = viewer;
    viewer.show(container, source.getAttribute("src")).catch((error) => {
      console.error("The mountain can not be displayed in 3D:", error);
    });
  }
})();
