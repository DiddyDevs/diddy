// The image contains only the components shipped in assets/plugins. The
// imports below are deliberately smaller than a general WASI polyfill.
const components = new Map();
const instances = new Map();
let next = 0;

const catalog = new Map();
globalThis.diddyPluginCatalog = () => JSON.stringify([...catalog.values()]);
export async function preparePlugins() {
  const response = await fetch(new URL("./plugins/catalog.json", import.meta.url));
  if (!response.ok) throw new Error("Missing plugin catalog");
  const entries = await response.json();
  await Promise.all(entries.map(async ({manifest, files}) => {
    const id = manifest.id;
    if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(id)) throw new Error("Invalid plugin ID");
    const base = new URL(`./plugins/${id}/`, import.meta.url);
    const {instantiate} = await import(new URL(id + ".js", base));
    const modules = new Map();
    await Promise.all(files.map(async file => {
      if (!file.startsWith(id + ".core") || !/^[-_a-z0-9.]+\.wasm$/.test(file)) throw new Error("Invalid component");
      modules.set(file, await WebAssembly.compileStreaming(fetch(new URL(file, base))));
    }));
    components.set(id, host => instantiate(file => modules.get(file), imports(host)));
    if (!["games","watch-together"].includes(id)) catalog.set(id,manifest);
  }));
}

function imports(host) {
  const random = () => crypto.getRandomValues(new BigUint64Array(1))[0];
  const denied = () => { throw new Error("WASI resource unavailable"); };
  const terminal = () => undefined;
  return {
    "diddy:plugin/host":host,
    "wasi:cli/environment":{getEnvironment:() => []},
    "wasi:cli/exit":{exit:denied,exitWithCode:denied},
    "wasi:cli/stderr":{getStderr:denied},
    "wasi:cli/stdin":{getStdin:denied},
    "wasi:cli/stdout":{getStdout:denied},
    "wasi:cli/terminal-input":{TerminalInput:class {}},
    "wasi:cli/terminal-output":{TerminalOutput:class {}},
    "wasi:cli/terminal-stderr":{getTerminalStderr:terminal},
    "wasi:cli/terminal-stdin":{getTerminalStdin:terminal},
    "wasi:cli/terminal-stdout":{getTerminalStdout:terminal},
    "wasi:clocks/monotonic-clock":{now:() => BigInt(Math.floor(performance.now()*1e6)),subscribeDuration:denied},
    "wasi:clocks/wall-clock":{now:() => {
      const ms = Date.now();
      return {seconds:BigInt(Math.floor(ms/1000)),nanoseconds:(ms%1000)*1e6};
    }},
    "wasi:io/error":{Error},
    "wasi:io/poll":{Pollable:class {},poll:denied},
    "wasi:io/streams":{InputStream:class {},OutputStream:class {}},
    "wasi:random/insecure-seed":{insecureSeed:() => [random(),random()]},
    "wasi:random/random":{getRandomU64:random},
  };
}

globalThis.diddyLoadPlugin = id => {
  const instance = {};
  const host = {log() {}};
  for (const name of ["ownUserId","sendMessage","notify","storageGet","storageSet","storageDelete","language","settings","displayName","encryptedDevices","sendCallMessage",
    "sendEncryptedCallMessage","setTicks","httpGet","setPage","pagePost","setCallView"]) {
    host[name] = (...args) => {
      const input = args.length === 1 ? args[0] ?? null : args;
      const data = JSON.stringify(input, (_, value) => typeof value === "bigint" ? Number(value) : value);
      const result = JSON.parse(instance.host(name, data));
      if ("Err" in result) throw result.Err;
      if (name === "httpGet") return BigInt(result.Ok);
      if (name === "settings") {
        for (const [, setting] of result.Ok) {
          if (setting.tag === "number") setting.val = BigInt(setting.val);
        }
      }
      return result.Ok ?? undefined;
    };
  }
  instance.guest = components.get(id)(host);
  instance.commands = instance.guest.init();
  instances.set(++next, instance);
  return next;
};
globalThis.diddyPluginCommands = handle => JSON.stringify(instances.get(handle).commands);
globalThis.diddyPluginEvent = (handle, data, host, operation = "event") => {
  const instance = instances.get(handle);
  instance.host = host;
  const event = JSON.parse(data);
  if (event.tag === "http-response") {
    const {id,result} = event.val;
    event.val = [BigInt(id), "Ok" in result ? {tag:"ok",val:result.Ok} : {tag:"err",val:result.Err}];
  }
  try {
    if (operation === "message") {
      event.timestampMs = BigInt(event.timestampMs);
      instance.guest.onMessage(event);
    } else if (operation === "command") {
      return JSON.stringify(instance.guest.onCommand(event));
    } else {
      instance.guest.onEvent(event);
    }
  } catch (error) {
    if (typeof error?.payload === "string") return error.payload;
    throw error;
  } finally {
    instance.host = undefined;
  }
};
globalThis.diddyUnloadPlugin = handle => instances.delete(handle);

// Each document gets a new channel. A late message from the old frame can
// never reach the next call or a different plugin.
const pages = new Map();
globalThis.diddyPage = (id, html, report) => {
  const previous = pages.get(id);
  previous?.port.close();
  previous?.frame.remove();
  pages.delete(id);
  if (!html) return;
  const frame = document.createElement("iframe");
  const player = html === "watch-together";
  if (!player) frame.setAttribute("sandbox", "allow-scripts");
  frame.allow = "autoplay; fullscreen; encrypted-media; camera 'none'; microphone 'none'; display-capture 'none'";
  frame.title = "Diddy plugin";
  // The filter changes nothing but how Chrome composes the frame. Without it,
  // Chrome takes the canvas below the frame for hidden by it and leaves it out.
  frame.style.cssText = "position:fixed;visibility:hidden;border:0;z-index:1;filter:opacity(1)";
  const {port1:port, port2} = new MessageChannel();
  const page = {frame,port};
  pages.set(id,page);
  port.onmessage = event => {
    if (pages.get(id) === page && (event.data === null || typeof event.data === "string")) {
      report(event.data);
    }
  };
  frame.addEventListener("load", () => {
    if (pages.get(id) === page) frame.contentWindow.postMessage(html, player ? location.origin : "*", [port2]);
  }, {once:true});
  frame.src = player ? "./watch.html#browser" : "./plugin.html";
  document.body.append(frame);
};
globalThis.diddyPagePost = (id, data) => pages.get(id)?.port.postMessage(data);
globalThis.diddyPagePlace = (id, x, y, w, h) => {
  const frame = pages.get(id)?.frame;
  if (frame) Object.assign(frame.style, {
    visibility:w && h ? "visible" : "hidden",
    left:x+"px", top:y+"px", width:w+"px", height:h+"px",
  });
};
globalThis.diddyPluginGet = async (url, max) => {
  const response = await fetch(url, {credentials:"omit",redirect:"error",signal:AbortSignal.timeout(10000)});
  const reader = response.body?.getReader();
  let bytes = 0, text = "";
  const decoder = new TextDecoder();
  while (reader) {
    const {value,done} = await reader.read();
    if (done) break;
    bytes += value.byteLength;
    if (bytes > max) {
      await reader.cancel();
      throw new Error("Response too large");
    }
    text += decoder.decode(value,{stream:true});
  }
  return JSON.stringify({status:response.status,body:text+decoder.decode()});
};

// Only Rust's validated player URL is used. No message HTML or plugin bridge.
let chatPlayer;
globalThis.diddyChatPlayer = (url, x, y, width, height) => {
  if (!url || chatPlayer?.src !== url) {
    chatPlayer?.remove();
    chatPlayer = undefined;
  }
  if (!url) return;
  if (!chatPlayer) {
    const frame = document.createElement("iframe");
    frame.title = "Chat video";
    frame.referrerPolicy = "strict-origin";
    frame.sandbox = "allow-scripts allow-same-origin allow-presentation";
    frame.allow = "autoplay; fullscreen; encrypted-media";
    frame.src = url;
    frame.style.cssText = "position:fixed;border:0;z-index:2";
    document.body.append(frame);
    chatPlayer = frame;
  }
  Object.assign(chatPlayer.style, {
    left: x+"px", top: y+"px", width: width+"px", height: height+"px",
  });
};
