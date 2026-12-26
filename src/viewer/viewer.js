/*
 * Shows the terrain around a mountain in an Anki card, slowly turning.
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
  /** Has to be the same as in src/render.rs. */
  const BACKGROUND = [10 / 255, 10 / 255, 13 / 255];
  /** The compass direction at the start. The same as in the picture. */
  const START_HEADING = 270;
  const DEGREES_PER_SECOND = 10;
  /** Milliseconds between two frames. Higher rates would only drain the battery. */
  const FRAME_TIME = 30;
  /** Without a graphics card, a single frame can keep all processors busy for 0.1 s. */
  const FRAME_TIME_WITHOUT_GPU = 1000;
  const MAX_PIXEL_RATIO = 2.5;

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
   * Returns the points of a patch and the triangles between them. Points are given in
   * metres to the east and north of the center, and above sea level.
   */
  function createMesh(patch) {
    const size = patch.grid;
    const heights = decodeHeights(decodeBase64(patch.heights), size);
    const points = new Float32Array(size * size * 3);
    const triangles = new Uint32Array((size - 1) * (size - 1) * 6);
    const coordinate = (index) => ((2 * index + 1) / size - 1) * patch.radius;
    let count = 0;
    const addTriangle = (a, b, c) => {
      if (heights[a] && heights[b] && heights[c]) {
        triangles[count++] = a;
        triangles[count++] = b;
        triangles[count++] = c;
      }
    };
    for (let row = 0, index = 0; row < size; row++) {
      for (let column = 0; column < size; column++, index++) {
        points[3 * index] = coordinate(column);
        points[3 * index + 1] = -coordinate(row);
        points[3 * index + 2] = heights[index]
          ? patch.base + patch.step * heights[index]
          : NaN;
        if (row > 0 && column > 0) {
          const northWest = index - size - 1;
          addTriangle(northWest, index - 1, northWest + 1);
          addTriangle(northWest + 1, index - 1, index);
        }
      }
    }
    return { points, triangles: triangles.subarray(0, count) };
  }

  // --- camera ----------------------------------------------------------------------------

  /** Counterpart of src/camera.rs, which contains more explanations. */
  const CAMERA = { distance: 1.8, elevation: 10, fill: 0.96 };

  /** Chooses the section such that the terrain is always completely visible. */
  function fitCamera(points, radius, aspect) {
    const distance = CAMERA.distance * radius;
    const sin = Math.sin((CAMERA.elevation * Math.PI) / 180);
    const cos = Math.cos((CAMERA.elevation * Math.PI) / 180);
    let lowest = Infinity;
    let highest = -Infinity;
    for (let i = 2; i < points.length; i += 3) {
      // comparisons with NaN are always false
      if (points[i] < lowest) lowest = points[i];
      if (points[i] > highest) highest = points[i];
    }
    const target = (lowest + highest) / 2;

    let width = 0;
    let bottom = Infinity;
    let top = -Infinity;
    for (let i = 0; i < points.length; i += 3) {
      const height = points[i + 2] - target;
      if (height !== height) continue;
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
      elevation: CAMERA.elevation,
      extent: [halfWidth, halfWidth / aspect],
      shift: (top + bottom) / 2,
    };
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
    uniform float distance, target, shift, radius;
    varying vec2 position; // on the texture, from 0 to 1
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
    }`;

  const FRAGMENT_SHADER = `
    precision highp float;
    uniform sampler2D image;
    uniform float visibleRadius;
    varying vec2 position;
    void main() {
      // a smooth border instead of the steps of the grid
      if (length(position - 0.5) > visibleRadius) discard;
      gl_FragColor = texture2D(image, position);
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
    gl.clearColor(...BACKGROUND, 1);

    function upload(patch) {
      const points = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, points);
      gl.bufferData(gl.ARRAY_BUFFER, patch.points, gl.STATIC_DRAW);
      const triangles = gl.createBuffer();
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, patch.triangles, gl.STATIC_DRAW);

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
          gl.uniform1f(uniforms.visibleRadius, 0.5 - 1.5 / patch.grid);
          gl.bindTexture(gl.TEXTURE_2D, texture);
          gl.bindBuffer(gl.ARRAY_BUFFER, points);
          const location = gl.getAttribLocation(program, "point");
          gl.enableVertexAttribArray(location);
          gl.vertexAttribPointer(location, 3, gl.FLOAT, false, 0, 0);
          gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, triangles);
          gl.drawElements(gl.TRIANGLES, patch.triangles.length, gl.UNSIGNED_INT, 0);
        }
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
      scene.patches.map(async (patch) => ({
        ...createMesh(patch),
        radius: patch.radius,
        grid: patch.grid,
        image: await loadImage(patch.texture),
      })),
    );
  }

  /**
   * There is only one viewer per page, which moves from card to card. Browsers limit the
   * number of WebGL contexts, and creating a new one for every card would leave the old
   * ones behind.
   */
  function createViewer() {
    const canvas = document.createElement("canvas");
    let renderer = createRenderer(canvas);
    /** The current mountain. */
    let name = null;
    let patches = null;
    let camera = null;
    /** The time at which the heading was START_HEADING. */
    let startTime = 0;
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

    function resize() {
      const ratio = Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO);
      const width = Math.round(canvas.clientWidth * ratio);
      const height = Math.round(canvas.clientHeight * ratio);
      if (!width || !height) return false;
      if (camera && canvas.width === width && canvas.height === height) return true;
      canvas.width = width;
      canvas.height = height;
      const [{ points, radius }] = patches;
      camera = fitCamera(points, radius, width / height);
      return true;
    }

    function frame(now) {
      // Stop if the card is gone or was replaced by the picture.
      if (!canvas.isConnected || !renderer || !patches) {
        isRunning = false;
        return;
      }
      requestAnimationFrame(frame);
      if (now - lastFrame < renderer.frameTime || !resize()) return;
      lastFrame = now;
      const seconds = (Date.now() - startTime) / 1000;
      renderer.draw(camera, START_HEADING - seconds * DEGREES_PER_SECOND);
      canvas.parentElement.classList.add("live");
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
        startTime = getStartTime(newName);
        lastFrame = -Infinity;
        start();
      },
    };
  }

  /**
   * Continues the rotation of the question when showing the answer. The page may have been
   * reloaded in between, so this needs to be stored.
   */
  function getStartTime(name) {
    const key = "swissMountains";
    const isAnswer = document.getElementById("answer") !== null;
    try {
      const last = JSON.parse(sessionStorage.getItem(key));
      if (isAnswer && last && last.name === name) return last.startTime;
      const startTime = Date.now();
      sessionStorage.setItem(key, JSON.stringify({ name, startTime }));
      return startTime;
    } catch (error) {
      return Date.now(); // storage is not available everywhere
    }
  }

  if (typeof module !== "undefined") {
    // for tests
    module.exports = { decodeHeights, createMesh, fitCamera, cameraAxes };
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
