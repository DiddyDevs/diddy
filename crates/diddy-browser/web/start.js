import "./access.js";
import "./preview.js";
import "./background.js";
import "./login.js";
import "./sounds.js";
import "./video.js";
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

async function loadApp() {
  const { default: init, start: run } = await import("./diddy.js");
  await init();
  return run;
}

async function presetHomeserver() {
  const response = await fetch("./config.json", { cache: "no-store" });
  if (!response.ok) throw new Error("Cannot load config.json");
  return (await response.json()).homeserver;
}

async function start() {
  if (typeof WebAssembly !== "object") {
    fail("This browser cannot run Diddy: it has no WebAssembly.");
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
    } else if (document.querySelector("body > canvas")) {
      boot.hidden = true;
      watcher.disconnect();
    }
  });
  watcher.observe(document.body, { childList: true });

  try {
    // Together, as each is at least one round trip and none needs another. The plugins have to
    // be there before the app starts: it reads the catalog and starts them without waiting.
    const [run, homeserver] = await Promise.all([
      loadApp(),
      presetHomeserver(),
      preparePlugins().catch(() => console.warn("Bundled plugins unavailable")),
    ]);
    run(homeserver);
  } catch (error) {
    watcher.disconnect();
    fail("Diddy could not be loaded. Check your connection and try again.", error);
  }
}

// The SDK stores and the session record have one writer per origin.
if (navigator.locks) {
  navigator.locks.request("diddy", { ifAvailable: true }, async (lock) => {
    if (!lock) return fail("Diddy is already open in another tab.");
    await start();
    await new Promise(() => {});
  }).catch((error) => fail("Cannot open Diddy.", error));
} else {
  start();
}
