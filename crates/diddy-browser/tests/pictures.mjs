import test from "node:test";
import assert from "node:assert/strict";

const workers = [];
globalThis.Worker = class {
  constructor(url) { this.url = url; this.asked = []; workers.push(this); }
  postMessage(message) { this.asked.push(message); }
  terminate() { this.ended = true; }
  answer(data) { this.onmessage({data}); }
};
await import("../web/pictures.js");
const {picture} = await import("../web/frames.js");
const decode = (...bytes) => diddyDecodePicture(Uint8Array.from(bytes), "image/png", 4, 3, 2, 1);

test("each picture gets its own answer, in whatever order they come", async () => {
  const [first, second, broken] = [decode(1), decode(2), decode(3)];
  assert.equal(workers.length, 1);
  const [one, two, three] = workers[0].asked;
  assert.deepEqual([...two.file], [2]);
  workers[0].answer({id:two.id, pixels:"two"});
  workers[0].answer({id:three.id, error:"damaged"});
  workers[0].answer({id:one.id, pixels:"one"});
  assert.deepEqual(await Promise.all([first, second]), ["one", "two"]);
  await assert.rejects(broken, /damaged/);
});

test("a worker that says nothing is replaced", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const lost = [decode(1), decode(2)];
  t.mock.timers.tick(20_000);
  for (const picture of lost) await assert.rejects(picture, /too long/);
  assert.ok(workers[0].ended);
  const next = decode(3);
  assert.equal(workers.length, 2);
  workers[1].answer({id:workers[1].asked[0].id, pixels:"three"});
  assert.equal(await next, "three");
  t.mock.timers.tick(20_000);
  assert.ok(!workers[1].ended);
});

test("without a usable worker the app decodes every picture itself", async () => {
  const picture = decode(1);
  workers.at(-1).onerror();
  await assert.rejects(picture, /No worker/);
  await assert.rejects(decode(2), /No worker/);
  assert.equal(workers.length, 2);
});

// The worker, with a canvas that hands out `noise` instead of what was drawn.
let noise;
let size;
let closed;
const answers = [];
class Canvas {
  constructor(width, height) { this.pixels = new Uint8ClampedArray(width * height * 4); this.width = width; }
  getContext() { return this; }
  fillRect(left, top, width, height) {
    const color = [...this.fillStyle.match(/\d+/g).map(Number), 255];
    for (let y = top; y < height; y++) {
      for (let x = left; x < width; x++) this.pixels.set(color, (y * this.width + x) * 4);
    }
  }
  drawImage() { this.fillStyle = "1 2 3"; this.fillRect(0, 0, this.width, 1); }
  getImageData() { return {data:noise ? this.pixels.fill(noise) : this.pixels}; }
}
async function load(name) {
  Object.assign(globalThis, {
    OffscreenCanvas:Canvas,
    postMessage:answer => answers.push(answer),
    createImageBitmap:async (source, {resizeWidth, resizeHeight}) => {
      const [width, height] = resizeWidth ? [resizeWidth, resizeHeight] : size;
      return {width, height, close:() => closed++};
    },
  });
  await import(`../web/pictures-worker.js?${name}`);
}

test("the worker scales, swaps red and blue, and keeps no picture", async () => {
  await load("works");
  const ask = async id => {
    closed = 0;
    await onmessage({data:{id, file:new Uint8Array(1), type:"image/png", width:4, height:3, toWidth:2, toHeight:1}});
    return answers.pop();
  };
  size = [4, 3];
  const {id, pixels} = await ask(7);
  assert.equal(id, 7);
  assert.deepEqual([...new Uint8Array(pixels)], [3, 2, 1, 255, 3, 2, 1, 255]);
  assert.equal(closed, 2);
  // Not turned upright.
  size = [3, 4];
  assert.match((await ask(8)).error, /Unexpected size/);
  assert.equal(closed, 1);
});

test("a browser that falsifies pixels is not used", async () => {
  noise = 255;
  await assert.rejects(load("noise"), /does not hand out pixels/);
});

// A page whose canvases remember what was done with them.
function canvases(t) {
  globalThis.document = {createElement(tag) {
    assert.equal(tag, "canvas");
    return {
      getContext(_kind, {willReadFrequently}) {
        this.read = willReadFrequently;
        return {
          drawImage:(video, x, y, width, height) => { this.shows = [video, width, height]; },
          getImageData:(x, y, width, height) => ({data:new Uint8ClampedArray(width*height*4).fill(7)}),
        };
      },
    };
  }};
  t.after(() => {
    delete globalThis.document;
    delete globalThis.GPUQueue;
  });
}

test("a video's picture stays on its canvas where the browser can copy that", t => {
  canvases(t);
  for (const queue of [undefined, class { copyExternalImageToTexture() {} }]) {
    globalThis.GPUQueue = queue;
    const holder = {};
    const first = picture(holder, "one", 4, 2);
    assert.deepEqual(first.shows, ["one", 4, 2]);
    assert.equal(first.read, false);
    assert.equal(picture(holder, "two", 4, 2), first);
    // The old one may still be on its way to the window, in the old size.
    const larger = picture(holder, "three", 8, 4);
    assert.notEqual(larger, first);
    assert.deepEqual([first.width, first.height, first.shows], [4, 2, ["two", 4, 2]]);
    assert.deepEqual([larger.width, larger.height], [8, 4]);
  }
});

test("a browser that cannot copy canvases gives the pixels of a video", t => {
  canvases(t);
  globalThis.GPUQueue = class {};
  const holder = {};
  const pixels = picture(holder, "one", 4, 2);
  assert.ok(pixels instanceof Uint8Array);
  assert.deepEqual([...pixels], Array(32).fill(7));
  assert.equal(holder.canvas.read, true);
});
