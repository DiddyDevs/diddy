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
    const { default: init } = await import("./diddy.js");
    await init();
  } catch (error) {
    watcher.disconnect();
    fail("Diddy could not be loaded. Check your connection and try again.", error);
  }
}

start();
