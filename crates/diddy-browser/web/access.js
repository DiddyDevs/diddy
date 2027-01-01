import {adoptPush, pushEnabled, setPush} from "./push.js";

// A native, keyboard-operable counterpart to the canvas. Never interpret
// room names, profiles or message bodies as markup.
const byId = id => document.getElementById(id);
const panel = byId("access");
let invoke, current;
// Each login owns its pending rooms, even when the same user signs back in.
let pendingRooms = new Set();
let composerVersion = 0;
globalThis.diddyReading = () => panel.open;
async function act(action, a = "", b = "", c = "") {
  byId("feedback").textContent = "";
  try {
    await invoke(action, a, b, c);
    return true;
  } catch (error) {
    byId("feedback").textContent = String(error);
    return false;
  }
}

function open() {
  if (!invoke || panel.open) return;
  panel.showModal();
  void act("refresh");
}
byId("access-open").onclick = open;
byId("access-close").onclick = () => panel.close();
panel.onclose = () => {
  byId("access-password").value = "";
  byId("messages").replaceChildren();
  byId("rooms").replaceChildren();
};
window.addEventListener("keydown", event => {
  if (event.altKey && event.shiftKey && event.code === "KeyD") {
    event.preventDefault();
    event.stopImmediatePropagation();
    open();
  } else if (panel.open) event.stopPropagation();
}, true);
globalThis.diddyAccess = (handler, server) => {
  invoke = handler;
  byId("access-server").value = server;
  for (const action of ["mic", "sound"]) {
    byId(action).onclick = () => act(action);
    document.addEventListener("diddy-" + action, () => {
      if (current?.audio) void act(action);
    });
  }
};
byId("access-login").onsubmit = async event => {
  event.preventDefault();
  const button = byId("login-submit");
  if (button.disabled) return;
  button.disabled = true;
  const password = byId("access-password");
  const pending = act("login", byId("access-server").value.trim(), byId("access-user").value.trim(), password.value);
  password.value = "";
  await pending;
  button.disabled = false;
};
byId("compose").onsubmit = async event => {
  event.preventDefault();
  const field = byId("message");
  const text = field.value;
  const room = current?.room;
  if (!room || !text.trim() || field.disabled) return;
  const rooms = pendingRooms;
  const version = composerVersion;
  rooms.add(room);
  field.disabled = true;
  const focused = document.activeElement;
  byId("feedback").textContent = "";
  try {
    await invoke("send", room, text, "");
    if (version === composerVersion) field.value = "";
  } catch (error) {
    if (version === composerVersion) byId("feedback").textContent = String(error);
  } finally {
    rooms.delete(room);
    if (rooms === pendingRooms && current?.room === room) {
      field.disabled = false;
      if (panel.open && version === composerVersion && document.activeElement === focused) field.focus();
    }
  }
};
byId("push").onclick = async event => {
  const button = event.currentTarget;
  const account = current?.account;
  if (!account) return;
  const on = !pushEnabled(account);
  button.disabled = true;
  // The browser may take several seconds to reach its push service.
  byId("feedback").textContent = on ? "Turning background notifications on…" : "Turning background notifications off…";
  try {
    await setPush(account, on, (key, url, subscription) => {
      // The handler acts on the account on screen, which must still be this one.
      if (current?.account !== account) throw new Error("Another account is on screen");
      return invoke("push", key, url, subscription);
    });
    byId("feedback").textContent = on ? "Background notifications enabled." : "Background notifications off.";
  } catch {
    byId("feedback").textContent = "Check your notification permissions and the server's Web Push configuration.";
  } finally {
    button.disabled = false;
    button.setAttribute("aria-pressed", String(pushEnabled(current?.account)));
  }
};

globalThis.diddyAccount = data => {
  const next = JSON.parse(data);
  if (current?.user && current.user !== next?.user) byId("access-user").value = "";
  if (next?.account) adoptPush(next.account);
  if (current?.room !== next?.room || current?.user !== next?.user) {
    composerVersion++;
    if (current?.user !== next?.user) pendingRooms = new Set();
    byId("message").disabled = pendingRooms.has(next?.room);
    byId("messages").replaceChildren();
    byId("message").value = "";
    byId("feedback").textContent = "";
  }
  current = next;
  byId("access-login").hidden = next !== null;
  byId("access-client").hidden = !next;
  byId("access-status").textContent = next ? next.user : next === false ? "Connecting…" : "Sign in";
  const heading = byId("room-heading");
  const name = next?.room ? next.rooms.find(([id]) => id === next.room)?.[1] ?? "" : "";
  if (heading.textContent !== name) heading.textContent = name;
  heading.hidden = !name;
  if (!panel.open || !next) return;
  byId("call-actions").hidden = !next.audio;
  if (next.audio) {
    byId("mic").setAttribute("aria-pressed", String(next.audio[0]));
    byId("sound").setAttribute("aria-pressed", String(next.audio[1]));
  }
  byId("push").setAttribute("aria-pressed", String(pushEnabled(next.account)));
  byId("compose").hidden = !next.room;
  const list = byId("rooms");
  const old = new Map([...list.children].map(el => [el.value, el]));
  const scrollTop = list.scrollTop;
  const focused = document.activeElement;
  let previous = null;
  for (const [id, name, unread] of next.rooms) {
    const button = old.get(id) || document.createElement("button");
    old.delete(id);
    button.value = id;
    const label = unread ? name + " (" + unread + " unread)" : name;
    if (button.textContent !== label) button.textContent = label;
    button.setAttribute("aria-current", String(id === next.room));
    if (!button.parentNode) button.onclick = () => act("room", id);
    // Moving the focused button would blur it. Move its siblings around it instead.
    const before = previous ? previous.nextSibling : list.firstChild;
    if (button !== focused && button !== before) list.insertBefore(button, before);
    previous = button;
  }
  for (const el of old.values()) el.remove();
  list.scrollTop = scrollTop;
};

globalThis.diddyTranscript = (room, data) => {
  if (!panel.open || !current || current.room !== room) return;
  const log = byId("messages");
  const old = new Map([...log.children].map(el => [el.dataset.id, el]));
  const lines = JSON.parse(data);
  const retained = new Set(lines.map(([id]) => id));
  // Allow a small gap for fractional scrolling. Measure before the log grows.
  const follow = !old.size || log.scrollHeight - log.clientHeight - log.scrollTop <= 8;
  const top = log.getBoundingClientRect().top;
  const anchor = !follow && [...old.values()].find(line =>
    retained.has(line.dataset.id) && line.getBoundingClientRect().bottom > top);
  const offset = anchor && anchor.getBoundingClientRect().top - top;

  // Evict first so a sliding window doesn't reinsert every retained live region entry.
  for (const [id, line] of old) {
    if (!retained.has(id)) line.remove();
  }
  let previous = null;
  for (const [id, text] of lines) {
    const line = old.get(id) || document.createElement("p");
    line.dataset.id = id;
    if (line.textContent !== text) line.textContent = text;
    const before = previous ? previous.nextSibling : log.firstChild;
    if (line !== before) log.insertBefore(line, before);
    previous = line;
  }
  if (follow) {
    log.scrollTop = log.scrollHeight;
  } else if (anchor) {
    // Correct only the displacement left after native scroll anchoring.
    const delta = anchor.getBoundingClientRect().top - log.getBoundingClientRect().top - offset;
    if (delta) log.scrollTop += delta;
  }
};
