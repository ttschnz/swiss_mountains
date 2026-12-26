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
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const FILES = {
  "viewer.js": read("../src/viewer/viewer.js"),
  // created by the test `write_scene_for_browser_test` in src/viewer/mod.rs
  "niesen.js": read("data/scene.js"),
  "eiger.js": read("data/scene.js"),
  "slow.js": read("data/scene.js"),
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
  const state = { frames: 0, contexts: 0, buffers: 0, textures: 0, heading: null };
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
  wrap(prototype, "createProgram", () => state.contexts++);
  wrap(prototype, "createBuffer", () => state.buffers++);
  wrap(prototype, "deleteBuffer", () => state.buffers--);
  wrap(prototype, "createTexture", () => state.textures++);
  wrap(prototype, "deleteTexture", () => state.textures--);
  wrap(prototype, "uniform3fv", (_, [x, y, z]) => {
    // only the axis to the right is always horizontal
    if (z === 0) state.heading = (Math.atan2(-y, x) * 180) / Math.PI;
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
  const url = `http://127.0.0.1:${server.address().port}/`;
  await send("Page.navigate", { url }, sessionId);
  await waitFor(run, "document.readyState === 'complete' && typeof show === 'function'");
  return run;
}

async function waitFor(run, condition) {
  for (let i = 0; i < 100; i++) {
    if (await run(condition).catch(() => false)) return;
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
    response.writeHead(content ? 200 : 404, {
      "content-type": name ? "text/javascript" : "text/html",
    });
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
  assert.equal(await run("state.textures"), 1);
});

test("there is a wall below the terrain", options, async () => {
  const run = await open();
  await run("show(question('niesen'))");
  await waitFor(run, "isLive()");
  const column = await run("getColumn()");
  const background = String([10, 10, 13]);
  const colors = column.filter((color) => String(color) !== background);
  const isTerrain = ([red, green]) => green > red + 10;
  const end = colors.findLastIndex(isTerrain) + 1;
  assert.ok(end > 20, `terrain: ${colors.join(" ")}`);
  // it is gray, and gets darker towards the bottom
  const wall = colors.slice(end);
  assert.ok(wall.length > 5, `wall: ${wall.join(" ")}`);
  assert.ok(wall.every(([red, green, blue]) => Math.abs(red - green) + Math.abs(red - blue) < 15));
  assert.ok(wall[0][0] > wall.at(-1)[0]);
  assert.equal(String(column[0]), background);
  assert.equal(String(column.at(-1)), background);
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
  const { contexts, buffers, textures } = await run("state");
  assert.deepEqual({ contexts, buffers, textures }, { contexts: 1, buffers: 2, textures: 1 });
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
  await run("context.restoreContext()");
  await waitFor(run, "isLive()");
});
