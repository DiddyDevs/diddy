// Has still pictures decoded in a worker of their own, so that the page goes on meanwhile. A
// picture that is refused here is decoded by the app itself.
const PATIENCE = 20_000;
const waiting = new Map();
let worker;
let unusable = false;
let last = 0;

// The pictures the worker had are the app's now.
function stop(reason) {
  worker?.terminate();
  worker = undefined;
  for (const {reject} of waiting.values()) reject(new Error(reason));
  waiting.clear();
}

function start() {
  worker = new Worker(new URL("./pictures-worker.js", import.meta.url));
  worker.onmessage = ({data:{id, pixels, error}}) => {
    const picture = waiting.get(id);
    waiting.delete(id);
    if (pixels) picture?.resolve(pixels);
    else picture?.reject(new Error(error));
  };
  // It did not load, or this browser lacks or falsifies what it needs: no use trying again.
  worker.onerror = () => {
    unusable = true;
    stop("No worker for pictures");
  };
}

// `data` lies in the app's memory, which moves: only a copy can be handed on.
globalThis.diddyDecodePicture = async (data, type, width, height, toWidth, toHeight) => {
  if (unusable) throw new Error("No worker for pictures");
  const file = data.slice();
  if (!worker) start();
  const id = ++last;
  const answer = new Promise((resolve, reject) => waiting.set(id, {resolve, reject}));
  worker.postMessage({id, file, type, width, height, toWidth, toHeight}, [file.buffer]);
  // A browser may end a worker without a word. The next picture gets a new one.
  const timer = setTimeout(() => stop("The picture took too long"), PATIENCE);
  try {
    return await answer;
  } finally {
    clearTimeout(timer);
  }
};
