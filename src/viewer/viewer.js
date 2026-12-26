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
  /** The colors have to be the same as in src/render.rs, which contains more explanations. */
  const BACKGROUND = [10, 10, 13];
  const WALL = [[26, 26, 30], [92, 90, 90]];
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

  // --- camera ----------------------------------------------------------------------------

  /** Counterpart of src/camera.rs, which contains more explanations. */
  const CAMERA = { distance: 1.8, elevation: 10, fill: 0.96 };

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
    return {
      distance,
      target,
      elevation,
      extent: [halfWidth, halfWidth / aspect],
      shift: (top + bottom) / 2,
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

  const VERTEX_SHADER = `
    attribute vec3 point;
    uniform vec3 right, up, forward;
    uniform vec2 extent;
    uniform float distance, target, shift, radius, bottom, top;
    varying vec2 position; // on the texture, from 0 to 1
    varying float height; // from 0 at the bottom to 1 at the highest point
    void main() {
      vec3 p = vec3(point.xy, point.z - target);
      float depth = dot(p, forward) + distance;
      float near = 0.1 * distance, far = 3.0 * distance;
      gl_Position = vec4(
        dot(p, right) / extent.x,
        (dot(p, up) - shift * depth) / extent.y,
        (depth * (far + near) - 2.0 * far * near) / (far - near),
        depth
      );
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

  /** Draws terrain on a canvas. Returns null if WebGL is not available. */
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

    const program = gl.createProgram();
    for (const [type, source] of [
      [gl.VERTEX_SHADER, VERTEX_SHADER],
      [gl.FRAGMENT_SHADER, FRAGMENT_SHADER],
    ]) {
      const shader = gl.createShader(type);
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
    gl.useProgram(program);
    const uniforms = {};
    for (let i = 0; i < gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS); i++) {
      const { name } = gl.getActiveUniform(program, i);
      uniforms[name] = gl.getUniformLocation(program, name);
    }
    gl.enable(gl.DEPTH_TEST);
    gl.enable(gl.CULL_FACE); // what is seen from behind is always hidden
    gl.clearColor(...BACKGROUND.map((value) => value / 255), 1);

    function upload(patch) {
      const points = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, points);
      gl.bufferData(gl.ARRAY_BUFFER, patch.points, gl.STATIC_DRAW);
      const triangles = gl.createBuffer();
      const { terrain, wall } = patch;
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
      const size = terrain.byteLength + wall.byteLength;
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, size, gl.STATIC_DRAW);
      gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER, 0, terrain);
      gl.bufferSubData(gl.ELEMENT_ARRAY_BUFFER, terrain.byteLength, wall);

      const texture = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, patch.image);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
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
      } else {
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      }
      return { patch, points, triangles, texture };
    }

    let uploads = [];
    return {
      frameTime: hasGpu ? FRAME_TIME : FRAME_TIME_WITHOUT_GPU,
      /** Replaces the terrain. */
      setPatches(patches) {
        for (const { points, triangles, texture } of uploads) {
          gl.deleteBuffer(points);
          gl.deleteBuffer(triangles);
          gl.deleteTexture(texture);
        }
        uploads = patches.map(upload);
      },
      draw(camera, heading) {
        gl.viewport(0, 0, canvas.width, canvas.height);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        const { right, up, forward } = cameraAxes(heading, camera.elevation);
        gl.uniform3fv(uniforms.right, right);
        gl.uniform3fv(uniforms.up, up);
        gl.uniform3fv(uniforms.forward, forward);
        gl.uniform2fv(uniforms.extent, camera.extent);
        gl.uniform1f(uniforms.distance, camera.distance);
        gl.uniform1f(uniforms.target, camera.target);
        gl.uniform1f(uniforms.shift, camera.shift);
        for (const { patch, points, triangles, texture } of uploads) {
          gl.uniform1f(uniforms.radius, patch.radius);
          gl.uniform1f(uniforms.bottom, patch.bottom);
          gl.uniform1f(uniforms.top, patch.top);
          gl.bindTexture(gl.TEXTURE_2D, texture);
          gl.bindBuffer(gl.ARRAY_BUFFER, points);
          const location = gl.getAttribLocation(program, "point");
          gl.enableVertexAttribArray(location);
          gl.vertexAttribPointer(location, 3, gl.FLOAT, false, 0, 0);
          gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
          const { terrain, wall } = patch;
          gl.uniform1i(uniforms.isWall, 0);
          gl.drawElements(gl.TRIANGLES, terrain.length, gl.UNSIGNED_INT, 0);
          gl.uniform1i(uniforms.isWall, 1);
          gl.drawElements(gl.TRIANGLES, wall.length, gl.UNSIGNED_INT, terrain.byteLength);
        }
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
        const isAnswer = document.getElementById("answer") !== null;
        const last = isAnswer ? restore() : null;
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

  async function loadPatches(name) {
    const scene = await loadScene(name);
    return Promise.all(
      scene.patches.map(async (patch) => {
        const mesh = createMesh(patch);
        return {
          ...mesh,
          outline: findOutline(mesh, patch.radius),
          radius: patch.radius,
          image: await loadImage(patch.texture),
        };
      }),
    );
  }

  /**
   * There is only one viewer per page, which moves from card to card. Browsers limit the
   * number of WebGL contexts, and creating a new one for every card would leave the old
   * ones behind.
   */
  function createViewer() {
    const canvas = document.createElement("canvas");
    const motion = createMotion(canvas, start);
    let renderer = createRenderer(canvas);
    /** The current mountain. */
    let name = null;
    let patches = null;
    let camera = null;
    let lastFrame = 0;
    let isRunning = false;

    canvas.addEventListener("webglcontextlost", (event) => {
      // happens on phones when switching to another app
      event.preventDefault();
      renderer = null;
      if (canvas.parentElement) canvas.parentElement.classList.remove("live");
    });
    canvas.addEventListener("webglcontextrestored", () => {
      renderer = createRenderer(canvas);
      if (renderer && patches) renderer.setPatches(patches);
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
      const [{ outline, radius }] = patches;
      camera = fitCamera(outline, radius, width / height, elevation);
      return true;
    }

    function frame(now) {
      // Stop if the card is gone or was replaced by the picture.
      if (!canvas.isConnected || !renderer || !patches) {
        isRunning = false;
        return;
      }
      const { heading, elevation, isAutomatic, isMoving } = motion.getView();
      // follow the finger as closely as possible
      const frameTime = isAutomatic ? renderer.frameTime : 0;
      if (now - lastFrame >= frameTime && updateCamera(elevation)) {
        lastFrame = now;
        renderer.draw(camera, heading);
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
      patches = null;
      loading = loadPatches(newName).then(
        (newPatches) => {
          // The next card may already be visible.
          if (name !== newName) return;
          patches = newPatches;
          camera = null;
          if (renderer) renderer.setPatches(patches);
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
        motion.start(newName);
        lastFrame = -Infinity;
        start();
      },
    };
  }

  if (typeof module !== "undefined") {
    // for tests
    module.exports = { decodeHeights, createMesh, fitCamera, findOutline, cameraAxes, viewAt };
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
