import "./access.js";
import "./alerts.js";
import "./history.js";
import "./preview.js";
import "./background.js";
import "./login.js";
import "./sounds.js";
import "./video.js";
import "./pictures.js";
import {preparePlugins} from "./plugins.js";
import "./calls.js";
// Loads the app and says in words what went wrong when it cannot. A module of
// its own because the server's Content Security Policy allows no inline script.

const boot = document.getElementById("boot");

function fail(message, detail) {
  boot.hidden = false;
  document.getElementById("boot-text").textContent = message;
  const small = document.getElementById("boot-detail");
  small.textContent = detail ? String(detail) : "";
  small.hidden = !detail;
  const button = document.getElementById("boot-reload");
  button.hidden = false;
  button.onclick = () => location.reload();
}

// Outside a secure context (plain HTTP on another host than localhost) there
// is no clipboard, and copying must not break the page.
if (!navigator.clipboard) {
  Object.defineProperty(navigator, "clipboard", {
    value: {
      writeText(text) {
        const field = document.createElement("textarea");
        field.value = text;
        const focused = document.activeElement;
        document.body.append(field);
        field.select();
        document.execCommand("copy");
        field.remove();
        focused?.focus();
        return Promise.resolve();
      },
      readText: () => Promise.reject(new Error("the clipboard needs HTTPS")),
      read: () => Promise.reject(new Error("the clipboard needs HTTPS")),
    },
  });
}

// The smallest module with a SIMD instruction: valid only where the client, which is compiled
// with SIMD, can load.
const simd = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0,
  10, 10, 1, 8, 0, 65, 0, 253, 15, 253, 98, 11,
]);

async function loadConfig() {
  const response = await fetch("./config.json", { cache: "no-store" });
  if (!response.ok) throw new Error("Cannot load config.json");
  return response.json();
}

async function start(release) {
  if (typeof WebAssembly !== "object") {
    fail("This browser cannot run Diddy: it has no WebAssembly.");
    return;
  }
  if (!WebAssembly.validate(simd)) {
    fail("This browser cannot run Diddy: it has no WebAssembly SIMD. Update it and try again.");
    return;
  }
  const probe = document.createElement("canvas");
  if (!navigator.gpu && !probe.getContext("webgl2")) {
    fail("This browser cannot run Diddy: it has neither WebGPU nor WebGL 2.");
    return;
  }

  // GPUI adds its canvas when the window opens; a graphics failure appends a
  // paragraph instead.
  const watcher = new MutationObserver(() => {
    const broken = [...document.body.children].find((element) =>
      element.textContent.startsWith("Failed to initialize"),
    );
    if (broken) {
      broken.remove();
      watcher.disconnect();
      fail("Diddy could not set up graphics in this browser.", broken.textContent);
      release?.();
    } else if (document.querySelector("body > canvas")) {
      boot.hidden = true;
      watcher.disconnect();
    }
  });
  watcher.observe(document.body, { childList: true });

  try {
    const { default: init, start: run } = await import("./diddy.js");
    const [{ homeserver }] = await Promise.all([
      loadConfig(),
      init(),
      preparePlugins().catch(() => console.warn("Bundled plugins unavailable")),
    ]);
    run(homeserver);
    return true;
  } catch (error) {
    watcher.disconnect();
    fail("Diddy could not be loaded. Check your connection and try again.", error);
  }
}

// The SDK stores and the session record have one writer per origin.
if (navigator.locks) {
  navigator.locks.request("diddy", { ifAvailable: true }, async (lock) => {
    if (!lock) return fail("Diddy is already open in another tab.");
    let release;
    const failed = new Promise(resolve => { release = resolve; });
    if (await start(release)) await failed;
  }).catch((error) => fail("Cannot open Diddy.", error));
} else {
  start();
}
