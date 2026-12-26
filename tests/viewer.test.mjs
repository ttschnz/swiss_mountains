/*
 * Tests how the viewer behaves in a browser when it is used by Anki:
 *
 *   node --test tests/viewer.test.mjs
 *
 * Needs Chromium or Chrome. Set CHROMIUM if it has an unusual name. There are no other
 * dependencies, the browser is controlled through its debugging protocol.
 */
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

const { viewAt, findFlare, cameraAxes } = createRequire(import.meta.url)("../src/viewer/viewer.js");
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const FILES = {
  "viewer.js": read("../src/viewer/viewer.js"),
  // created by the test `write_scene_for_browser_test` in src/viewer/mod.rs
  "niesen.js": read("data/scene.js"),
  "niesen.webp": readFileSync(new URL("data/scene.webp", import.meta.url)),
  "eiger.js": read("data/scene.js"),
  "slow.js": read("data/scene.js"),
  // the first version did not contain any names, surroundings or the position of the sun
  "old.js": read("data/scene.js").replace(/"peaks":.*,"version"/, '"version"'),
  // the last peak is on a red mark on the ground, and is the one to guess here
  "mark.js": read("data/scene.js").replace(/"peaks":\[(.*),({[^{]*})\]/, '"peaks":[$2,$1]'),
};

/** Does the same as the reviewer of Anki (ts/reviewer/index.ts) when showing a card. */
const PAGE = `<!doctype html>
<style>${read("../src/anki/card.css")}</style>
<div id="qa"></div>
<script>
  async function show(html) {
    const qa = document.getElementById("qa");
    qa.innerHTML = html;
    // scripts are not executed when setting innerHTML
    for (const old of qa.getElementsByTagName("script")) {
      const script = document.createElement("script");
      for (const { name, value } of old.attributes) script.setAttribute(name, value);
      const loaded = new Promise((resolve) => (script.onload = script.onerror = resolve));
      old.replaceWith(script);
      await loaded;
    }
  }
  const image = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='800' height='500'/>";
  const question = (name) =>
    '<div class="mountain"><img src="' + image + '"><source src="' + name + '.js"></div>' +
    '<script src="viewer.js"></' + 'script>';
  const answer = (name) => question(name) + '<hr id="answer">' + name;

  // observe what the viewer does
  const state = { frames: 0, programs: 0, buffers: 0, textures: 0, gestures: 0 };
  const wrap = (prototype, name, before) => {
    const original = prototype[name];
    prototype[name] = function (...values) {
      before(...values);
      return original.apply(this, values);
    };
  };
  const { prototype } = WebGL2RenderingContext;
  wrap(prototype, "drawElements", () => {
    state.frames++;
    // microtasks run when everything is drawn, but before it is displayed
    queueMicrotask(readColumn);
  });
  wrap(prototype, "createProgram", () => state.programs++);
  wrap(prototype, "createBuffer", () => state.buffers++);
  wrap(prototype, "deleteBuffer", () => state.buffers--);
  wrap(prototype, "createTexture", () => state.textures++);
  wrap(prototype, "deleteTexture", () => state.textures--);
  const { getUniformLocation } = prototype;
  let forward = null;
  prototype.getUniformLocation = function (program, name) {
    const location = getUniformLocation.call(this, program, name);
    if (name === "forward") forward = location;
    return location;
  };
  wrap(prototype, "uniform3fv", (location, [x, y, z]) => {
    if (location !== forward) return;
    state.heading = (Math.atan2(x, y) * 180) / Math.PI;
    state.elevation = (Math.asin(-z) * 180) / Math.PI;
  });
  // This is how AnkiDroid decides if it should look for a gesture (ankidroid-reviewer.js).
  document.addEventListener("touchend", ({ target, touches }) => {
    if (touches.length === 0 && !target.closest(".tappable")) state.gestures++;
  });
  const isLive = () => document.querySelector(".mountain").classList.contains("live");

  /** Returns the colors in the middle of the next frame, from top to bottom. */
  const getColumn = () => new Promise((resolve) => (state.onColumn = resolve));
  function readColumn() {
    if (!state.onColumn) return;
    const gl = document.querySelector("canvas").getContext("webgl2");
    const { width, height } = gl.canvas;
    const pixels = new Uint8Array(4 * height);
    gl.readPixels(width >> 1, 0, 1, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    const rows = Array.from({ length: height }, (_, y) => [...pixels.subarray(4 * y, 4 * y + 3)]);
    state.onColumn(rows.reverse());
    state.onColumn = null;
  }

  const visibleNames = () =>
    [...document.querySelectorAll(".pin")]
      .filter((pin) => getComputedStyle(pin).opacity === "1")
      .map((pin) => pin.textContent);
  const centerOf = (selector) => {
    const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
    return [x + width / 2, y + height / 2];
  };
  // AnkiDroid and AnkiMobile do not turn the card when tapping on a link
  const isLink = (selector) =>
    document.elementFromPoint(...centerOf(selector)).closest("a[href]") !== null;

  /** Returns the average difference of two pictures, and how much of them is very different. */
  async function compare(...urls) {
    const [width, height] = [400, 250];
    const [a, b] = await Promise.all(urls.map(async (url) => {
      const image = new Image();
      image.src = url;
      await image.decode();
      const context = new OffscreenCanvas(width, height).getContext("2d");
      context.drawImage(image, 0, 0, width, height);
      return context.getImageData(0, 0, width, height).data;
    }));
    const differences = a.map((value, index) => Math.abs(value - b[index]));
    return {
      average: differences.reduce((sum, value) => sum + value, 0) / differences.length,
      different: differences.filter((value) => value > 40).length / differences.length,
    };
  }
</script>`;

const names = [process.env.CHROMIUM, "chromium", "chromium-browser", "google-chrome", "chrome"];
const chromium = names.find((name) => name && !spawnSync(name, ["--version"]).error);
const options = { skip: chromium ? false : "there is no Chromium" };

let server, browser, socket, profile;
const pending = new Map();

/** Sends a command to the browser. */
function send(method, params = {}, sessionId = undefined) {
  const id = pending.size + 1;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });
}

/** Opens a page and returns a function to execute code in it. */
async function open() {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  const run = async (expression) => {
    const options = { expression, awaitPromise: true, returnByValue: true };
    const { result, exceptionDetails } = await send("Runtime.evaluate", options, sessionId);
    if (exceptionDetails) throw new Error(exceptionDetails.exception.description);
    return result.value;
  };
  run.send = (method, params) => send(method, params, sessionId);
  run.click = async (selector) => {
    const [x, y] = await run(`centerOf("${selector}")`);
    for (const type of ["mousePressed", "mouseReleased"]) {
      const event = { type, x, y, button: "left", clickCount: 1 };
      await run.send("Input.dispatchMouseEvent", event);
    }
  };
  /** Looks at a picture of the name. The styles do not tell if it was really drawn. */
  run.isReadable = async () => {
    const clip = await run(`(() => {
      const label = document.querySelector(".guess .pin-label").getBoundingClientRect();
      const { x, y, width, height } = label;
      return { x: x + 3, y: y + 3, width: width - 6, height: height - 6, scale: 1 };
    })()`);
    const { data } = await run.send("Page.captureScreenshot", { clip });
    const darkest = await run(`(async () => {
      const image = new Image();
      image.src = "data:image/png;base64,${data}";
      await image.decode();
      const { width, height } = image;
      const canvas = Object.assign(document.createElement("canvas"), { width, height });
      const context = canvas.getContext("2d");
      context.drawImage(image, 0, 0);
      return Math.min(...context.getImageData(0, 0, width, height).data);
    })()`);
    // the text is almost black, and gray while it is blurred
    return darkest < 80;
  };
  /** Returns the url of a picture of an element. */
  run.screenshot = async (selector) => {
    const element = `document.querySelector("${selector}")`;
    const clip = { ...(await run(`${element}.getBoundingClientRect().toJSON()`)), scale: 1 };
    const { data } = await run.send("Page.captureScreenshot", { clip });
    return `data:image/png;base64,${data}`;
  };
  const url = `http://127.0.0.1:${server.address().port}/`;
  await run.send("Page.navigate", { url });
  await waitFor(run, "document.readyState === 'complete' && typeof show === 'function'");
  return run;
}

/** Touches the picture with any number of fingers. Positions are relative to its size. */
async function touch(run, type, ...fingers) {
  const { x, y, width, height } = await run(
    "document.querySelector('canvas').getBoundingClientRect().toJSON()",
  );
  const touchPoints = fingers.map(([column, row], id) => {
    return { id, x: x + column * width, y: y + row * height };
  });
  await run.send("Input.dispatchTouchEvent", { type, touchPoints });
}

/** Moves a finger over the picture. It rests at the end, and everything is drawn after that. */
async function swipe(run, [startX, startY], [endX, endY]) {
  await touch(run, "touchStart", [startX, startY]);
  for (let t = 0.1; t < 1.05; t += 0.1) {
    const position = [startX + t * (endX - startX), startY + t * (endY - startY)];
    await touch(run, "touchMove", position);
  }
  await sleep(300);
  await touch(run, "touchEnd");
  await sleep(200);
}

/** The condition is either code for the page or a function. */
async function waitFor(run, condition) {
  const check = typeof condition === "function" ? condition : () => run(condition);
  for (let i = 0; i < 100; i++) {
    if (await check().catch(() => false)) return;
    await sleep(50);
  }
  assert.fail(`${condition} did not happen`);
}

/** Difference between two directions in degrees. */
const difference = (a, b) => Math.abs(((((a - b + 180) % 360) + 360) % 360) - 180);

before(async () => {
  if (!chromium) return;
  server = createServer(async (request, response) => {
    const name = request.url.slice(1);
    if (name === "slow.js") await sleep(500);
    const content = name ? FILES[name] : PAGE;
    const type = name.endsWith(".webp") ? "image/webp" : name ? "text/javascript" : "text/html";
    response.writeHead(content ? 200 : 404, { "content-type": type });
    response.end(content);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

  profile = mkdtempSync(join(tmpdir(), "viewer-test-"));
  browser = spawn(chromium, [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    "--use-angle=swiftshader", // works without a graphics card
    "--enable-unsafe-swiftshader",
    "--no-first-run",
  ]);
  const address = await new Promise((resolve, reject) => {
    let output = "";
    browser.stderr.on("data", (data) => {
      output += data;
      const match = output.match(/ws:\/\/\S+/);
      if (match) resolve(match[0]);
    });
    browser.on("exit", () => reject(new Error(output)));
  });
  socket = new WebSocket(address);
  socket.onmessage = ({ data }) => {
    const { id, result, error } = JSON.parse(data);
    if (!id) return;
    if (error) pending.get(id).reject(new Error(error.message));
    else pending.get(id).resolve(result);
  };
  await new Promise((resolve) => (socket.onopen = resolve));
});

after(async () => {
  if (!chromium) return;
  const closed = new Promise((resolve) => browser.on("exit", resolve));
  send("Browser.close");
  await closed;
  server.close();
  rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
});

test("the terrain is shown and continues to turn on the answer", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const start = await run("state.heading");
  assert.ok(difference(start, 270) < 10, `started at ${start}`);
  await sleep(2500);
  await run("show(answer('niesen'))");
  await waitFor(run, "isLive()");
  const turned = difference(await run("state.heading"), start);
  assert.ok(turned > 10 && turned < 60, `turned by ${turned}`);
  assert.equal(await run("state.textures"), 5);
});

test("the first frame looks like the picture", options, async () => {
  const run = await open();
  await run("Date.now = () => 0; document.body.style.width = '400px'"); // it does not turn
  // the picture does not contain any names
  await run("document.head.append(Object.assign(document.createElement('style'), " +
    "{ textContent: '.pins { display: none }' })), 0");
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const screenshot = await run.screenshot(".mountain");
  const { average, different } = await run(`compare("niesen.webp", "${screenshot}")`);
  assert.ok(average < 0.7 && different < 0.001, `${average} on average, ${different} very different`);
});

test("there is a wall in decks without surroundings", options, async () => {
  const run = await open();
  assert.ok(!FILES["old.js"].includes("sun") && !FILES["old.js"].includes("surroundings"));
  // it must not matter what was visible before
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  await run("show(question('old'))");
  await waitFor(run, "isLive()");
  const column = await run("getColumn()");
  const isSky = ([red, , blue]) => blue > red + 30;
  assert.ok(isSky(column[0]) && isSky(column.at(-1)));
  const colors = column.filter((color) => !isSky(color));
  const isTerrain = ([red, green]) => green > red + 10;
  const end = colors.findLastIndex(isTerrain) + 1;
  assert.ok(end > 20, `terrain: ${colors.join(" ")}`);
  // it is gray, and gets darker towards the bottom
  const wall = colors.slice(end);
  assert.ok(wall.length > 5, `wall: ${wall.join(" ")}`);
  assert.ok(wall.every(([red, green, blue]) => Math.abs(red - green) + Math.abs(red - blue) < 15));
  assert.ok(wall[0][0] > wall.at(-1)[0]);
});

test("the compass turns with the terrain", options, async () => {
  const run = await open();
  for (const seconds of [0, 7, 14, 26]) {
    await run(`Date.now = () => 0; show(question("niesen"))`);
    await waitFor(run, "isLive()");
    await run(`Date.now = () => 1000 * ${seconds}; state.heading = null`);
    await waitFor(run, "state.heading !== null");
    const { heading, needle, letter } = await run(`(() => {
      const center = (selector) => {
        const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
        return [x + width / 2, y + height / 2];
      };
      /** Clockwise from the top of the compass, in degrees. */
      const angle = (selector) => {
        const [[x, y], [centerX, centerY]] = [center(selector), center(".compass circle")];
        return (Math.atan2(x - centerX, centerY - y) * 180) / Math.PI;
      };
      return {
        heading: state.heading,
        needle: angle('.compass g path[fill="#e8402f"]'),
        letter: angle(".compass svg > path"),
      };
    })()`);
    assert.ok(difference(heading, 270 - 10 * seconds) < 1, `heading: ${heading}`);
    // the north is on the left side when looking to the east
    assert.ok(difference(needle, -heading) < 15, `needle: ${needle} at ${heading}`);
    assert.ok(difference(letter, -heading) < 2, `letter: ${letter} at ${heading}`);
  }
});

test("the name is blurred until it is clicked", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive() && visibleNames().length > 0");
  assert.deepEqual(await run("visibleNames()"), ["Niesen"]);
  assert.equal(await run.isReadable(), false);
  assert.equal(await run("isLink('.guess .pin-label')"), true);
  assert.equal(await run("isLink('canvas')"), false);

  await run.click("canvas");
  await sleep(500);
  assert.equal(await run.isReadable(), false);

  await run.click(".guess .pin-label");
  await waitFor(run, "visibleNames().includes('Meiehöri')");
  await waitFor(run, run.isReadable);
  assert.equal(await run("visibleNames()[0]"), "Niesen");
  assert.equal(await run("isLink('.guess .pin-label')"), false);
  assert.equal(await run("location.hash"), "");

  // the same card can be the next one again
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  assert.equal(await run.isReadable(), false);
  assert.deepEqual(await run("visibleNames()"), ["Niesen"]);
});

test("the answer contains all names", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  await run("show(answer('niesen'))");
  await waitFor(run, "visibleNames().includes('Meiehöri')");
  await waitFor(run, run.isReadable);
  // some platforms load the page again
  const again = await open();
  await again("show(answer('niesen'))");
  await waitFor(again, "visibleNames().includes('Meiehöri')");
  await waitFor(again, again.isReadable);
});

test("the names are hidden with old styles", options, async () => {
  const run = await open();
  // AnkiDroid still uses the old styles after importing a newer deck, until it is restarted
  await run(`document.querySelector("style").textContent = \`
    .mountain { position: relative }
    .mountain img { display: block; width: 100% }
    .mountain canvas { position: absolute; top: 0; left: 0; width: 100%; height: 100% }\`, 0`);
  await run("show(question('niesen'))");
  await waitFor(run, "isLive() && visibleNames().length > 0");
  assert.deepEqual(await run("visibleNames()"), ["Niesen"]);
  assert.equal(await run.isReadable(), false);
});

/** Returns how far a pin is to the right and below of the summit it belongs to, in pixels. */
async function measurePin(run, card = "niesen") {
  // keep the picture after it was displayed, to be able to read it
  await run(`
    const { getContext } = HTMLCanvasElement.prototype;
    HTMLCanvasElement.prototype.getContext = function (type, options) {
      return getContext.call(this, type, { ...options, preserveDrawingBuffer: true });
    }, 0`);
  await run(`show(answer("${card}"))`);
  await waitFor(run, "isLive()");
  // there is a red mark on the ground, which has a name as well
  return run(`(() => {
    const canvas = document.querySelector("canvas");
    const { width, height } = canvas;
    const copy = Object.assign(document.createElement("canvas"), { width, height });
    const context = copy.getContext("2d");
    context.drawImage(canvas, 0, 0);
    const { data } = context.getImageData(0, 0, width, height);
    const mark = [];
    for (let i = 0; i < width * height; i++) {
      if (data[4 * i] > 180 && data[4 * i + 1] < 80) mark.push([i % width, i / width]);
    }
    const mean = (axis) => mark.reduce((sum, pixel) => sum + pixel[axis], 0) / mark.length;
    const isMark = (pin) => pin.textContent === "Mark";
    const pin = [...document.querySelectorAll(".pin")].find(isMark).getBoundingClientRect();
    const area = canvas.getBoundingClientRect();
    const x = ((pin.left - area.left) / area.width) * width;
    const y = ((pin.top - area.top) / area.height) * height;
    return [x - mean(0), y - mean(1)];
  })()`);
}

test("the pins hover slightly above the summits", options, async () => {
  // AnkiDroid has a setting for the size of cards, which is implemented like this
  for (const zoom of [1, 0.6]) {
    const run = await open();
    await run(`document.documentElement.style.zoom = ${zoom}, 0`);
    const [x, y] = await measurePin(run);
    assert.ok(Math.abs(x) < 3 && y < -3 && y > -8, `it is at ${x}, ${y}`);
  }
  // the red dot is higher up
  const [x, y] = await measurePin(await open(), "mark");
  assert.ok(Math.abs(x) < 3 && y < -8 && y > -16, `it is at ${x}, ${y}`);
});

test("cards without names still work", options, async () => {
  const run = await open();
  await run("show(question('old'))");
  await waitFor(run, "isLive()");
  await run("show(answer('old'))");
  await waitFor(run, "isLive()");
  assert.equal(await run("document.querySelector('.pin')"), null);
});

test("a card that is shown twice while loading still works", options, async () => {
  // Anki does this for the first card
  const run = await open();
  await run("show(question('slow'))");
  await run("show(question('slow'))");
  assert.equal(await run("isLive()"), false);
  await waitFor(run, "isLive()");
});

test("quickly changing cards does not leave anything behind", options, async () => {
  const run = await open();
  for (let i = 0; i < 20; i++) {
    await run(`show(question('${i % 2 ? "niesen" : "eiger"}')), 0`);
    await sleep(i * 5);
  }
  await waitFor(run, "isLive()");
  const { programs, buffers, textures } = await run("state");
  assert.deepEqual({ programs, buffers, textures }, { programs: 7, buffers: 6, textures: 5 });
});

test("nothing is drawn while there are other cards", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  await run("show('1 + 1 = ?')");
  await sleep(100);
  const { frames } = await run("state");
  await sleep(2500);
  assert.equal((await run("state")).frames, frames);
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
});

test("the picture stays if the terrain can not be loaded", options, async () => {
  const run = await open();
  await run("show(question('missing'))");
  await sleep(300);
  assert.equal(await run("isLive()"), false);
  // this does not affect other cards
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
});

test("the picture stays if there is no WebGL", options, async () => {
  const run = await open();
  await run("HTMLCanvasElement.prototype.getContext = () => null, 0");
  await run("show(question('niesen'))");
  await sleep(300);
  assert.equal(await run("isLive()"), false);
  assert.equal(await run("document.querySelector('canvas')"), null);
});

test("the answer keeps the mountain visible and marks it on the map", options, async () => {
  const run = await open();
  const template = read("../src/anki/back.html").replace(/{{[#/].*?}}/g, "");
  await run(`
    const map = image.replace("500", "800");
    const fields = { FrontSide: question("niesen"), Name: "Niesen", Map: '<img src="' + map + '">' };
    show(${JSON.stringify(template)}.replace(/{{(.*?)}}/g, (_, name) => fields[name] || ""))`);
  await waitFor(run, "isLive()");
  const layout = await run(`
    document.getElementById("answer").scrollIntoView(); // Anki does this
    const box = (selector) => document.querySelector(selector).getBoundingClientRect().toJSON();
    const ring = getComputedStyle(document.querySelector(".map"), "::after");
    const marker = [ring.left, ring.top].map(parseFloat);
    ({ mountain: box(".mountain"), map: box(".map img"), marker, height: innerHeight })`);
  const { mountain, map, marker, height } = layout;
  assert.ok(map.bottom > height, "there should be too little space for everything");
  assert.ok(mountain.top >= 0 && mountain.bottom < height, JSON.stringify(layout));
  const [x, y] = marker;
  assert.ok(Math.hypot(x - map.width / 2, y - map.height / 2) < 0.1, JSON.stringify(layout));
});

test("it recovers from losing the graphics context", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  await run(`
    const gl = document.querySelector("canvas").getContext("webgl2");
    const context = gl.getExtension("WEBGL_lose_context");
    context.loseContext()`);
  await waitFor(run, "!isLive()");
  // the picture is visible again, which has its own compass
  const visibility = "getComputedStyle(document.querySelector('.compass')).visibility";
  assert.equal(await run(visibility), "hidden");
  await run("context.restoreContext()");
  await waitFor(run, "isLive()");
  assert.equal(await run(visibility), "visible");
});

test("swiping sideways turns the mountain", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const before = await run("state");
  // Fingers do not move in a straight line, but this should not tilt it.
  await swipe(run, [0.2, 0.4], [0.7, 0.7]);
  const after = await run("state");
  // 90° are half of the width. It already turned a bit in the other direction before.
  const turned = ((after.heading - before.heading + 540) % 360) - 180;
  assert.ok(turned > 65 && turned < 91, `turned by ${turned}`);
  assert.equal(after.elevation, before.elevation);

  // it stands still, so there is nothing to draw
  await sleep(1500);
  assert.equal(await run("state.frames"), after.frames);

  // the answer shows the same view, and the next card starts from the beginning
  await run("show(answer('niesen'))");
  await waitFor(run, "isLive()");
  const answer = await run("state");
  assert.deepEqual([answer.heading, answer.elevation], [after.heading, after.elevation]);
  await run("show(question('eiger'))");
  await waitFor(run, "isLive()");
  const next = await run("state");
  assert.ok(difference(next.heading, 270) < 10, `started at ${next.heading}`);
  assert.equal(next.elevation, before.elevation);
});

test("swiping works with old styles and zoomed cards", options, async () => {
  const run = await open();
  // AnkiDroid still uses the old styles after importing a newer deck, until it is restarted.
  // It also has a setting for the size of cards, which is implemented like this.
  await run(`
    document.querySelector("style").textContent = \`
      html { zoom: 0.5 }
      .mountain { position: relative }
      .mountain img { display: block; width: 100% }
      .mountain canvas { position: absolute; top: 0; left: 0; width: 100%; height: 100% }\`;
    show(question("niesen"))`);
  await waitFor(run, "isLive()");
  const before = await run("state.heading");
  await swipe(run, [0.25, 0.5], [0.75, 0.5]);
  const turned = (((await run("state.heading")) - before + 540) % 360) - 180;
  assert.ok(turned > 65 && turned < 91, `turned by ${turned}`);
});

test("swiping up or down tilts the mountain, which continues to turn", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const elevation = async () => Math.round(await run("state.elevation"));
  assert.equal(await elevation(), 10);
  await swipe(run, [0.5, 0.2], [0.6, 0.4]);
  const tilted = await elevation();
  assert.ok(tilted > 20 && tilted < 40, `tilted to ${tilted}`);
  // there are limits
  await swipe(run, [0.5, 0.1], [0.5, 0.9]);
  assert.equal(await elevation(), 45);
  await swipe(run, [0.5, 0.9], [0.5, 0.1]);
  assert.equal(await elevation(), 0);

  const heading = await run("state.heading");
  await sleep(2500);
  const turned = difference(await run("state.heading"), heading);
  assert.ok(turned > 10 && turned < 60, `turned by ${turned}`);
});

test("a swipe can start on the name", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive() && visibleNames().length > 0");
  const [x, y] = await run("centerOf('.guess .pin-label')");
  const area = await run("document.querySelector('canvas').getBoundingClientRect().toJSON()");
  const [column, row] = [(x - area.x) / area.width, (y - area.y) / area.height];
  let before = await run("state.heading");
  await swipe(run, [column, row], [column + 0.3, row]);
  assert.ok(difference(await run("state.heading"), before) > 30);

  // with a mouse, there is a click at the end
  before = await run("state.heading");
  const mouse = (type, x) =>
    run.send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: 1, clickCount: 1 });
  await mouse("mousePressed", x);
  for (let i = 1; i <= 10; i++) await mouse("mouseMoved", x + (i / 10) * 0.3 * area.width);
  await mouse("mouseReleased", x + 0.3 * area.width);
  await sleep(300);
  assert.ok(difference(await run("state.heading"), before) > 30);
  assert.equal(await run.isReadable(), false);
  // it can still be revealed
  await run.click(".guess .pin-label");
  await waitFor(run, run.isReadable);
});

test("only taps are left to the app", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const tap = async () => {
    await touch(run, "touchStart", [0.5, 0.5]);
    await touch(run, "touchEnd");
  };
  await tap();
  assert.equal(await run("state.gestures"), 1);
  await swipe(run, [0.5, 0.5], [0.8, 0.5]);
  assert.equal(await run("state.gestures"), 1);
  await swipe(run, [0.5, 0.5], [0.5, 0.8]);
  assert.equal(await run("state.gestures"), 1);
  await tap();
  assert.equal(await run("state.gestures"), 2);
});

test("taps, zooming and cancelled swipes do not stop the mountain", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const before = await run("state");
  await touch(run, "touchStart", [0.4, 0.5]);
  await touch(run, "touchEnd");
  // e.g. for a gesture of the operating system
  await touch(run, "touchStart", [0.4, 0.5]);
  await touch(run, "touchMove", [0.42, 0.5]);
  await touch(run, "touchMove", [0.44, 0.5]);
  await touch(run, "touchCancel");
  // The browser zooms if there are two fingers, but needs a moment to notice. With this, it
  // never does.
  await run("document.querySelector('canvas').style.touchAction = 'none', 0");
  await touch(run, "touchStart", [0.4, 0.5]);
  await touch(run, "touchStart", [0.4, 0.5], [0.6, 0.5]);
  for (let i = 1; i <= 10; i++) {
    await touch(run, "touchMove", [0.4 - i / 40, 0.5], [0.6 + i / 40, 0.5]);
  }
  await touch(run, "touchEnd");
  await sleep(2500);
  const after = await run("state");
  const turned = difference(after.heading, before.heading);
  assert.ok(turned > 10 && turned < 60, `turned by ${turned}`);
  assert.equal(after.elevation, before.elevation);
});

test("the picture stays sharp while the mountain stands still", options, async () => {
  const run = await open();
  const resize = (width, deviceScaleFactor) => {
    const size = { width, height: 700, deviceScaleFactor, mobile: false };
    return run.send("Emulation.setDeviceMetricsOverride", size);
  };
  await resize(800, 1);
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  await swipe(run, [0.4, 0.5], [0.6, 0.5]);
  const { heading, frames } = await run("state");
  await run("const canvas = document.querySelector('canvas')");
  for (const [width, deviceScaleFactor] of [[400, 1], [600, 2]]) {
    await resize(width, deviceScaleFactor);
    const clientWidth = width - 16; // the margin of the page
    await waitFor(run, `canvas.clientWidth === ${clientWidth}`);
    await waitFor(run, `canvas.width === ${deviceScaleFactor * clientWidth}`);
  }
  const state = await run("state");
  assert.ok(state.frames > frames);
  assert.equal(state.heading, heading);
});

test("the lens flare needs a visible sun", () => {
  const grid = 50;
  const radius = 5000;
  /** Terrain of one height, with a ridge from west to east behind the center. */
  const createGround = (height, ridge) => {
    const points = new Float32Array(3 * grid * grid);
    for (let i = 0; i < grid * grid; i++) {
      points[3 * i + 2] = Math.floor(i / grid) === 15 ? ridge : height;
    }
    return { points, grid, radius };
  };
  const camera = { distance: 12000, target: 1000, extent: [0.5, 0.4], shift: 0, highest: 6000 };
  const axes = cameraAxes(0, 10);
  const strength = (heading, elevation, ground = createGround(1000, 1000)) =>
    findFlare(ground, camera, axes, cameraAxes(heading, -elevation).forward)?.strength ?? 0;

  assert.equal(strength(0, 5), 1);
  assert.equal(strength(180, 5), 0); // behind the camera
  assert.equal(strength(60, 5), 0); // next to the picture
  const edge = strength(26, 5);
  assert.ok(edge > 0 && edge < 1, `at the edge: ${edge}`);

  assert.equal(strength(0, 5, createGround(1000, 6000)), 0); // behind the ridge
  // it disappears gradually
  const ridges = Array.from({ length: 101 }, (_, i) => strength(0, 5, createGround(1000, 1000 + 50 * i)));
  assert.ok(ridges.every((value, i) => i === 0 || value <= ridges[i - 1]));
  assert.ok(ridges.some((value) => value > 0 && value < 1));
  // beyond the national border, there is no terrain that could hide it
  assert.equal(strength(0, 5, createGround(0, 0)), 1);
  assert.equal(strength(0, 5, createGround(NaN, NaN)), 1);
});

test("the mountain slows down after a swipe", () => {
  const motion = { time: 5000, heading: 100, elevation: 20, speed: -200, isAutomatic: false };
  const headings = Array.from({ length: 11 }, (_, i) => viewAt(motion, 5000 + 50 * i).heading);
  const steps = headings.slice(1).map((heading, i) => headings[i] - heading);
  assert.equal(headings[0], 100);
  // 200° per second are 10° in 50 ms
  assert.ok(steps[0] > 9 && steps[0] < 10, `first step: ${steps[0]}`);
  assert.ok(steps.every((step, i) => i === 0 || step < steps[i - 1] || step === 0));
  assert.equal(steps.at(-1), 0);
  assert.equal(viewAt(motion, 5100).isMoving, true);
  assert.equal(viewAt(motion, 5500).isMoving, false);
});
