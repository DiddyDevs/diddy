"use strict";
// The page of the Games plugin: the lobby, and what all games draw with. The protocol with the
// plugin is in the module docs of ../plugin.rs. This file is everything a game needs to know.
//
// == A game ======================================================================================
//
// One call per game, from <kind>.js (poker, last_card, blackjack, roulette), with its styles in
// <kind>.css scoped under `.game-<kind>`:
//
//   Games.register("poker", {
//     emblem() -> Node,            // optional: the small picture on the game's tile
//     options: [field, ...],       // optional: what the host can set for a table
//     wire(values) -> object,      // optional: form values -> the table's `options`
//     summary(options, ctx) -> string,  // optional: words `options` in the lobby
//     mount(root, ctx) -> { update(pub, priv, state), unmount() },
//   });
//
// field:  { key, type: "number", label, default, min, max, step }
//         { key, type: "choice", label, default, choices: [{ value, label | text }] }
//         { key, type: "toggle", label, default }
//         `label` is a message key of the game (see i18n.js), `text` is shown as it is.
//         Without `wire`, the options are { [key]: value } of all fields; without `summary`,
//         each field is worded from its label. `options` come from the host and may be anything.
//
// mount:  called once when the table starts (or a page opens on a running or closed table), and
//         again after a change of language. `root` is an empty `div.game.game-<kind>` that fills the page below the header. Build
//         the DOM here, usually with Table.create(root, ...).
// update: called with full snapshots, again and again, also with the same one: it must be
//         idempotent. Keep nodes and change them (UI.keyed, UI.text), do not rebuild.
//           pub    Game::public of the game
//           priv   Game::private for this device, or null (spectator, or not arrived yet).
//                  An earlier one may stay in sight while the next is on its way, but only
//                  within the same round, and never with a move to make.
//           state  { tableId, seq, role: "host"|"player"|"spectator", me: player id | null,
//                    players: [{ id, userId, name, me }],  // at the table now, in seat order
//                    options,                              // as the table was opened
//                    closed,    // the table is over: show the last state, offer no moves
//                    initial,   // first update after mount: place everything, animate nothing
//                    busy,      // a command of this page is under way: hold back one-shot moves
//                    refusal,   // { number, code } | null; the shell already shows the text
//                    language } // "en" | "de"
// unmount: optional; stop timers and observers of your own.
//
// ctx:    send(action)          sends {"do":"act","action":action}
//         t(key, values)        a text of the game's namespace or the shared one
//         chips(n)              an amount worded in the language (= Chips.format)
//         name(playerId)        display name, also of players who left; "You"/"Du" for oneself
//         remaining(deadline)   milliseconds until a deadline of the game, never below 0
//         turn(mine)            tell the shell whether this player is to move (window title,
//                               accent on the controls)
//
// Rules: texts from others (names, anything in pub and priv) go in with textContent or UI.h,
// never as markup. No external resources; images only as data: URLs or inline SVG (UI.svg).
// Sizes in em: the root font grows with the window (about 11px at 480x270, 17px at 1280x720).
// Buttons that act get aria-disabled rather than disabled, so that focus stays.
// The smallest panel is 480x270: below 360px of height base.css makes cards smaller and shows bets
// as numbers only; check a game there first.
//
// To try a game without a call, open dev.html#running and, in the browser's console:
//   dev.post(dev.snapshot({ kind: "poker", phase: "running", public: {..}, private: {..} }))
// What the game sends is in dev.sent.
//
// == The pieces ==================================================================================
//
// Here: UI, Anim, Countdown, Actions, Table.  cards.js: Cards.  chips.js: Chips, Amount.
// Each is documented where it is defined.

// --- UI -----------------------------------------------------------------------------------------
// UI.h(tag, props, ...children)   element. props: class, text, on: {event: fn}, data: {..},
//                                 vars: {"--x": ..}; everything else is an attribute (false/null
//                                 leaves it out). Strings as children become text.
// UI.svg(tag, attributes, ...children)
// UI.text(el, text)               sets textContent if it differs
// UI.attr(el, name, value)        sets or, for false/null, removes an attribute
// UI.keyed(container, items, { key(item), create(item), update(el, item, isNew), remove(el) })
//                                 keeps one child per item, by key, in order; focus survives.
//                                 `remove` may animate, and must then remove the element itself.
//                                 Returns Map key -> element. The container holds only these.
// UI.color(playerId)              one of ten player colours, for chips and marks. Never the only
//                                 way to tell players apart: add UI.initial(name) or the name.
const UI = (() => {
  const SVG = "http://www.w3.org/2000/svg";
  const COLORS = ["#6fa8dc", "#e59866", "#8fce7e", "#e6c85c", "#e57f8f",
    "#5fc7bd", "#d3a6e0", "#c4b7a6", "#a9bf5a", "#f0a3c8"];
  const keys = new WeakMap();

  function append(element, children) {
    for (const child of children.flat()) {
      if (child !== null && child !== undefined && child !== false) element.append(child);
    }
    return element;
  }

  function attr(element, name, value) {
    if (value === false || value === null || value === undefined) element.removeAttribute(name);
    else element.setAttribute(name, value === true ? "" : String(value));
  }

  function h(tag, props, ...children) {
    const element = document.createElement(tag);
    for (const [name, value] of Object.entries(props || {})) {
      if (name === "class") element.className = value;
      else if (name === "text") element.textContent = value;
      else if (name === "on") {
        for (const [event, listener] of Object.entries(value)) element.addEventListener(event, listener);
      } else if (name === "data") Object.assign(element.dataset, value);
      else if (name === "vars") {
        for (const [key, v] of Object.entries(value)) element.style.setProperty(key, v);
      } else attr(element, name, value);
    }
    return append(element, children);
  }

  function svg(tag, attributes, ...children) {
    const element = document.createElementNS(SVG, tag);
    for (const [name, value] of Object.entries(attributes || {})) attr(element, name, value);
    return append(element, children);
  }

  function text(element, value) {
    const next = value === null || value === undefined ? "" : String(value);
    if (element.textContent !== next) element.textContent = next;
  }

  function keyed(container, items, { key, create, update, remove }) {
    const old = new Map();
    for (const child of container.children) {
      if (keys.has(child)) old.set(keys.get(child), child);
    }
    const focused = document.activeElement;
    const wanted = items.map((item) => {
      const id = String(key(item));
      let element = old.get(id);
      const isNew = element === undefined;
      if (isNew) {
        element = create(item);
        keys.set(element, id);
      }
      old.delete(id);
      return { id, item, element, isNew };
    });
    for (const element of old.values()) {
      // No longer found by its key, so a later item with the same key gets a fresh one.
      keys.delete(element);
      if (remove) remove(element);
      else element.remove();
    }
    let next = container.firstElementChild;
    for (const { element } of wanted) {
      while (next && !keys.has(next)) next = next.nextElementSibling; // being removed
      if (element === next) next = next.nextElementSibling;
      else container.insertBefore(element, next);
    }
    if (focused && focused !== document.activeElement && focused.isConnected) {
      focused.focus({ preventScroll: true });
    }
    const result = new Map();
    for (const { id, item, element, isNew } of wanted) {
      if (update) update(element, item, isNew);
      result.set(id, element);
    }
    return result;
  }

  return Object.freeze({
    h,
    svg,
    attr,
    text,
    keyed,
    color: (id) => COLORS[Math.abs(Number(id) || 0) % COLORS.length],
    initial: (name) => (Array.from(String(name || "?").replace(/^@/, ""))[0] || "?").toUpperCase(),
  });
})();

// --- Anim ---------------------------------------------------------------------------------------
// Short movements that show where something came from or went. All do nothing where the user
// prefers reduced motion (promises still resolve).
//   Anim.reduced()
//   Anim.from(el, source, { delay, duration })     el, already in place, arrives from `source`
//   Anim.fly(node, from, to, { delay, duration })  a throwaway node travels from `from` to `to`
//                                                  and is removed. Returns a promise.
// `source`, `from`, `to`: elements or DOMRects. Read a rect before removing its element.
const Anim = (() => {
  const query = window.matchMedia("(prefers-reduced-motion: reduce)");
  const EASE = "cubic-bezier(.2,.7,.25,1)";
  const rect = (target) => (target instanceof Element ? target.getBoundingClientRect() : target);
  const middle = (r) => ({ x: r.left + r.width / 2, y: r.top + r.height / 2 });

  return Object.freeze({
    reduced: () => query.matches,
    from(element, source, { delay = 0, duration = 280 } = {}) {
      if (query.matches || !source || !element.animate) return Promise.resolve();
      const a = middle(rect(source));
      const b = middle(element.getBoundingClientRect());
      return element.animate(
        [{ translate: `${a.x - b.x}px ${a.y - b.y}px`, opacity: 0.4 }, { translate: "0px 0px", opacity: 1 }],
        { duration, delay, easing: EASE, fill: "backwards" },
      ).finished.catch(() => {});
    },
    fly(node, from, to, { delay = 0, duration = 340 } = {}) {
      if (query.matches || !from || !to || !node.animate) return Promise.resolve();
      const a = middle(rect(from));
      const b = middle(rect(to));
      const carrier = UI.h("div", { class: "flying", "aria-hidden": "true" }, node);
      document.body.append(carrier);
      const at = (p) => `translate(${p.x}px, ${p.y}px) translate(-50%, -50%)`;
      return carrier.animate([{ transform: at(a) }, { transform: at(b) }],
        { duration, delay, easing: EASE, fill: "both" })
        .finished.catch(() => {}).then(() => carrier.remove());
    },
  });
})();

// --- Countdown ----------------------------------------------------------------------------------
// A ring that empties until a deadline (milliseconds of the host's clock, as games give them).
//   Countdown.ring() -> element
//   Countdown.set(element, deadline | null, total)   `total`: the whole time limit in ms, if the
//                                                    game knows it; else what was left when the
//                                                    deadline first showed up.
// Countdown.offset is the host's clock minus ours, kept by the shell.
const Countdown = (() => {
  const LENGTH = 2 * Math.PI * 8;
  const state = { offset: 0 };
  const remaining = (deadline) => Math.max(0, deadline - (Date.now() + state.offset));

  function draw(element) {
    const left = remaining(Number(element.dataset.deadline));
    const share = Math.min(1, left / Math.max(1, Number(element.dataset.total)));
    element.querySelector(".ring-left").style.strokeDashoffset = String(LENGTH * (1 - share));
    const seconds = Math.ceil(left / 1000);
    element.classList.toggle("is-urgent", seconds <= 5);
    UI.text(element.querySelector("text"), seconds > 99 ? "" : seconds);
    UI.attr(element, "aria-label", I18n.t("shared", "countdown", { n: seconds }));
  }

  setInterval(() => document.querySelectorAll(".ring[data-deadline]").forEach(draw), 200);

  return Object.freeze({
    get offset() { return state.offset; },
    set offset(value) { state.offset = Number(value) || 0; },
    remaining,
    ring() {
      return UI.svg("svg", { class: "ring", viewBox: "0 0 20 20", role: "img", hidden: true },
        UI.svg("circle", { class: "ring-track", cx: 10, cy: 10, r: 8 }),
        UI.svg("circle", { class: "ring-left", cx: 10, cy: 10, r: 8, transform: "rotate(-90 10 10)",
          "stroke-dasharray": LENGTH }),
        UI.svg("text", { x: 10, y: 10 }));
    },
    set(element, deadline, total) {
      if (!deadline) {
        delete element.dataset.deadline;
        UI.attr(element, "hidden", true);
        return;
      }
      if (element.dataset.deadline !== String(deadline)) {
        element.dataset.deadline = String(deadline);
        element.dataset.total = String(total || remaining(deadline));
      } else if (total) element.dataset.total = String(total);
      UI.attr(element, "hidden", false);
      draw(element);
    },
  });
})();

// --- Actions ------------------------------------------------------------------------------------
// Buttons for moves, with keyboard shortcuts.
//   Actions.update(container, [{ id, label, detail, key, tone, disabled, press() }])
// `label` and `detail` (e.g. an amount) are shown as they are; `key` is one letter or digit that
// presses the button from anywhere on the page but a text field; `tone` is "turn" (the move that
// is up, in the accent), "primary", "plain" (default), "quiet" or "danger". Buttons are kept by
// `id`, so focus stays across updates.
const Actions = (() => {
  const presses = new WeakMap();

  function create() {
    const button = UI.h("button", { type: "button", class: "btn" },
      UI.h("span", { class: "btn-label" }), UI.h("span", { class: "btn-detail" }), UI.h("kbd"));
    button.addEventListener("click", () => {
      const press = presses.get(button);
      if (press && button.getAttribute("aria-disabled") !== "true") press();
    });
    return button;
  }

  function update(button, action) {
    presses.set(button, action.press);
    button.className = `btn btn-${action.tone || "plain"}`;
    UI.text(button.children[0], action.label);
    UI.text(button.children[1], action.detail);
    const key = action.key ? String(action.key).toLowerCase() : null;
    UI.text(button.children[2], key ? key.toUpperCase() : "");
    UI.attr(button, "data-key", key);
    UI.attr(button, "aria-keyshortcuts", key);
    UI.attr(button, "aria-disabled", action.disabled ? "true" : null);
  }

  document.addEventListener("keydown", (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey || event.repeat || event.defaultPrevented) return;
    if (event.target.closest?.("input:not([type=range]):not([type=checkbox]), select, textarea")) return;
    if (document.querySelector("dialog[open]")) return;
    const key = event.key.toLowerCase();
    const button = Array.from(document.querySelectorAll("button[data-key]"))
      .find((b) => b.dataset.key === key && b.getAttribute("aria-disabled") !== "true" && b.getClientRects().length);
    if (button) {
      event.preventDefault();
      button.click();
    }
  });

  return Object.freeze({
    update(container, actions) {
      container.classList.add("actions");
      UI.keyed(container, actions, { key: (a) => a.id, create, update });
    },
  });
})();

// --- Table --------------------------------------------------------------------------------------
// The felt with seats around it, and below it the dock with one's own hand and controls.
//
//   const table = Table.create(root, { layout: "ring" | "arc" | "row" });
//     ring  seats all around, oneself at the bottom, the others clockwise (Poker, Last Card)
//     arc   seats along the lower edge, the bank goes into `top` (Blackjack)
//     row   a line of small seats above the felt, which is all the game's (Roulette)
//
//   table.area     the whole field above the dock, for measuring and as animation source
//   table.top      top middle of the felt: bank, deck
//   table.center   middle of the felt: the board, the pot, a wheel
//                  Cards in top, center, seats and hand have a fitting `--card-w` already, smaller
//                  in a low window: set your own only where a game needs it.
//   table.hand     left of the dock: one's own cards (Cards.fan)
//   table.note     a line above the controls, for short words to this player
//   table.amount   for Amount.create(...).element
//   table.actions  for Actions.update
//   Empty parts of the dock take no room.
//
//   table.seats(list) -> Map id -> { element, cards, bet, plate }
//     list in seating order: { id, name, stack, state, dealer, turn, deadline, total, me, dim,
//     empty }. Only `id` is required; `stack` is a number or null; `state` a short text ("Folded");
//     `turn` marks who is to move, `deadline`/`total` show the ring (see Countdown); `dim` for
//     folded or away; `empty` is a free place (name it "Free" yourself).
//     `cards` and `bet` are yours to fill: cards sit on the table side of the plate, the bet
//     further towards the middle. Seats are kept by id.
const Table = (() => {
  // Where `count` seats go around a table, as shares (0..1) of the room left to move a seat in,
  // the first at the bottom middle, the others clockwise. `aspect` is that room's width/height.
  // The path is a pill shape, so that wide tables seat people mostly above and below.
  function ring(count, aspect) {
    const width = Math.max(1, aspect);
    const straight = width - 1;
    const bend = Math.PI / 2;
    const length = 2 * straight + 2 * bend;
    const points = [];
    for (let i = 0; i < count; i++) {
      let s = (length * i) / count;
      let x;
      let y;
      if (s <= straight / 2) [x, y] = [width / 2 - s, 1];
      else if ((s -= straight / 2) <= bend) {
        const a = Math.PI / 2 + s / 0.5;
        [x, y] = [0.5 + 0.5 * Math.cos(a), 0.5 + 0.5 * Math.sin(a)];
      } else if ((s -= bend) <= straight) [x, y] = [0.5 + s, 0];
      else if ((s -= straight) <= bend) {
        const a = -Math.PI / 2 + s / 0.5;
        [x, y] = [width - 0.5 + 0.5 * Math.cos(a), 0.5 + 0.5 * Math.sin(a)];
      } else [x, y] = [width - 0.5 - (s - bend), 1];
      points.push({ x: x / width, y });
    }
    return points;
  }

  /** Left to right along the lower edge, the outer seats a little higher. */
  function arc(count) {
    return Array.from({ length: count }, (_, i) => {
      const x = count === 1 ? 0.5 : i / (count - 1);
      return { x, y: 1 - 0.4 * (2 * x - 1) ** 2 };
    });
  }

  const side = (p) => (p.y < 0.28 ? "n" : p.y > 0.72 ? "s" : p.x < 0.5 ? "w" : "e");

  function createSeat() {
    const ringElement = Countdown.ring();
    return UI.h("div", { class: "seat" },
      UI.h("div", { class: "seat-cards" }),
      UI.h("div", { class: "seat-plate" },
        UI.h("span", { class: "seat-name" }),
        UI.h("span", { class: "seat-line" },
          UI.h("span", { class: "seat-stack" }), UI.h("span", { class: "seat-state" })),
        ringElement,
        UI.h("span", { class: "seat-dealer", role: "img" }, "D")),
      UI.h("div", { class: "seat-bet" }));
  }

  function updateSeat(element, seat) {
    for (const [name, on] of [["is-turn", seat.turn], ["is-me", seat.me], ["is-dim", seat.dim], ["is-empty", seat.empty]]) {
      element.classList.toggle(name, Boolean(on));
    }
    const plate = element.children[1];
    const [name, line, ringElement, dealer] = plate.children;
    UI.text(name, seat.name);
    UI.attr(name, "title", seat.name);
    const stack = seat.stack === null || seat.stack === undefined ? "" : Chips.format(seat.stack);
    UI.text(line.children[0], stack);
    UI.text(line.children[1], seat.state);
    line.hidden = !stack && !seat.state;
    Countdown.set(ringElement, seat.deadline, seat.total);
    plate.classList.toggle("has-ring", Boolean(seat.deadline));
    UI.attr(dealer, "hidden", !seat.dealer);
    UI.attr(dealer, "aria-label", I18n.t("shared", "seat.dealer"));
  }

  function create(root, { layout = "ring" } = {}) {
    const top = UI.h("div", { class: "table-top" });
    const center = UI.h("div", { class: "table-center" });
    const seatsElement = UI.h("div", { class: "seats" });
    const area = UI.h("div", { class: `table table-${layout}` },
      UI.h("div", { class: "felt" }), top, center, seatsElement);
    const hand = UI.h("div", { class: "dock-hand" });
    const note = UI.h("p", { class: "dock-note" });
    const amount = UI.h("div", { class: "dock-amount" });
    const actions = UI.h("div", { class: "dock-actions actions" });
    const dock = UI.h("div", { class: "dock" }, hand,
      UI.h("div", { class: "dock-side" }, note, amount, actions));
    root.append(area, dock);
    let order = [];

    function relayout() {
      const seats = Array.from(seatsElement.children);
      if (!seats.length || layout === "row") return;
      const count = order.length;
      const width = area.clientWidth;
      const height = area.clientHeight;
      if (!width || !height) return;
      const em = parseFloat(getComputedStyle(area).fontSize);
      const perRow = layout === "arc" ? count : Math.max(2, Math.ceil(count / 2));
      const seatWidth = Math.max(4.6 * em, Math.min(8.4 * em, (width / perRow) * 0.9));
      area.style.setProperty("--seat-w", `${seatWidth}px`);
      // A fixed guess, not the measured height: a game fills in cards afterwards, and seats must not
      // move for that.
      const seatHeight = 4.5 * em;
      const points = layout === "arc"
        ? arc(count)
        : ring(count, (width - seatWidth) / Math.max(1, height - seatHeight));
      const mine = layout === "ring" ? Math.max(0, order.findIndex((s) => s.me)) : 0;
      const byId = new Map(seats.map((element) => [element.dataset.seat, element]));
      order.forEach((seat, i) => {
        const element = byId.get(String(seat.id));
        const point = points[(i - mine + count) % count];
        if (!element || !point) return;
        element.style.setProperty("--x", point.x.toFixed(4));
        element.style.setProperty("--y", point.y.toFixed(4));
        // Along an arc everything a seat puts down goes above it: the neighbours are beside it.
        element.dataset.side = layout === "arc" ? "s" : side(point);
      });
    }

    new ResizeObserver(relayout).observe(area);

    return Object.freeze({
      area, top, center, hand, note, amount, actions,
      relayout,
      seats(list) {
        order = list;
        const elements = UI.keyed(seatsElement, list, {
          key: (seat) => seat.id,
          create: (seat) => {
            const element = createSeat();
            element.dataset.seat = String(seat.id);
            return element;
          },
          update: updateSeat,
        });
        relayout();
        return new Map(list.map((seat) => {
          const element = elements.get(String(seat.id));
          const [cards, plate, bet] = element.children;
          return [seat.id, { element, cards, plate, bet }];
        }));
      },
    });
  }

  return Object.freeze({ create, ring, arc });
})();

// --- The lobby and what surrounds a game ----------------------------------------------------------
const Games = (() => {
  /** As GameKind::players in game.rs (checked by the tests of page.rs). */
  const KINDS = {
    poker: { min: 2, max: 8 },
    last_card: { min: 2, max: 8 },
    blackjack: { min: 1, max: 7 },
    roulette: { min: 1, max: 10 },
  };
  /** After this a command counts as lost and its button works again. */
  const BUSY_MS = 4000;
  const games = new Map();
  const t = (key, values) => I18n.t("shared", key, values);

  let snapshot; // undefined: nothing heard yet; null: no call
  let hadCall = false;
  let screen = null; // { id, element, update() }
  let chosen = "poker";
  let settingsOpen = false;
  const formValues = new Map(); // kind -> values of its options
  let choosingAnew = null; // the closed table whose "New table" was pressed
  let busy = null;
  let shownRefusal = 0;
  let names = new Map(); // player id -> user id, of the current table
  let namesTable = "";
  let app;
  let notice;
  let noticeTimer;
  let dialog;

  const tableKey = (table) => JSON.stringify(table.id);
  const userName = (userId) => snapshot?.names?.[userId] || userId;
  const isMe = (userId) => userId === snapshot?.own?.user_id;

  function send(command) {
    if (!window.diddy) return;
    window.diddy.send(JSON.stringify(command));
    const table = snapshot?.table;
    clearTimeout(busy?.timer);
    busy = {
      command: command.do,
      table: table ? tableKey(table) : "",
      seq: table?.seq,
      refusal: snapshot?.refusal?.number,
      timer: setTimeout(() => {
        busy = null;
        render();
      }, BUSY_MS),
    };
    queueMicrotask(render);
  }

  function settle() {
    if (!busy) return;
    const table = snapshot?.table;
    const same = (table ? tableKey(table) : "") === busy.table && table?.seq === busy.seq &&
      snapshot?.refusal?.number === busy.refusal;
    if (!same) {
      clearTimeout(busy.timer);
      busy = null;
    }
  }

  function say(text) {
    UI.text(notice, text);
    notice.classList.add("is-shown");
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => notice.classList.remove("is-shown"), Math.max(3500, text.length * 60));
  }

  // --- choosing a game --------------------------------------------------------------------------

  function valuesOf(kind) {
    let values = formValues.get(kind);
    if (!values) {
      values = Object.fromEntries((games.get(kind)?.options || []).map((f) => [f.key, f.default]));
      formValues.set(kind, values);
    }
    return values;
  }

  function field(kind, spec) {
    const values = valuesOf(kind);
    const label = I18n.t(kind, spec.label);
    let input;
    if (spec.type === "choice") {
      input = UI.h("select", {}, spec.choices.map((choice, i) =>
        UI.h("option", { value: i }, choice.text ?? I18n.t(kind, choice.label))));
      input.value = String(Math.max(0, spec.choices.findIndex((c) => c.value === values[spec.key])));
      input.addEventListener("change", () => { values[spec.key] = spec.choices[input.value].value; });
    } else if (spec.type === "toggle") {
      input = UI.h("input", { type: "checkbox" });
      input.checked = Boolean(values[spec.key]);
      input.addEventListener("change", () => { values[spec.key] = input.checked; });
    } else {
      input = UI.h("input", { type: "number", inputmode: "numeric", min: spec.min, max: spec.max, step: spec.step || 1 });
      input.value = String(values[spec.key]);
      input.addEventListener("input", () => {
        const number = Math.round(Number(input.value));
        if (input.value.trim() && Number.isFinite(number)) {
          values[spec.key] = Math.min(spec.max ?? number, Math.max(spec.min ?? 0, number));
        }
      });
      input.addEventListener("change", () => { input.value = String(values[spec.key]); });
    }
    return UI.h("label", { class: `field field-${spec.type}` }, UI.h("span", {}, label), input);
  }

  function chooseScreen() {
    const kinds = Object.keys(KINDS);
    const form = UI.h("div", { class: "form", id: "settings" });
    const toggle = UI.h("button", { type: "button", class: "btn btn-quiet disclosure", "aria-controls": "settings" },
      t("choose.settings"));
    const open = UI.h("button", { type: "button", class: "btn btn-primary" }, t("choose.open"));
    const tiles = kinds.map((kind) => {
      const game = games.get(kind);
      return UI.h("button", { type: "button", class: "tile", role: "radio", data: { kind } },
        UI.h("span", { class: "tile-emblem", "aria-hidden": "true" }, game?.emblem?.()),
        UI.h("span", { class: "tile-name" }, t("game." + kind)),
        UI.h("span", { class: "tile-players" }, t("players.range", KINDS[kind])),
        UI.h("span", { class: "tile-blurb" }, I18n.has(kind, "blurb") ? I18n.t(kind, "blurb") : ""));
    });

    function select(kind, focus) {
      chosen = kind;
      for (const tile of tiles) {
        const on = tile.dataset.kind === kind;
        tile.setAttribute("aria-checked", String(on));
        tile.tabIndex = on ? 0 : -1;
        if (on && focus) tile.focus();
      }
      const fields = games.get(kind)?.options || [];
      form.replaceChildren(...fields.map((spec) => field(kind, spec)));
      toggle.hidden = !fields.length;
      showSettings();
    }

    function showSettings() {
      const fields = games.get(chosen)?.options || [];
      form.hidden = !settingsOpen || !fields.length;
      toggle.setAttribute("aria-expanded", String(!form.hidden));
    }

    const group = UI.h("div", { class: "tiles", role: "radiogroup", "aria-label": t("choose.title") }, tiles);
    for (const tile of tiles) tile.addEventListener("click", () => select(tile.dataset.kind));
    group.addEventListener("keydown", (event) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      select(kinds[(kinds.indexOf(chosen) + step + kinds.length) % kinds.length], true);
    });
    toggle.addEventListener("click", () => {
      settingsOpen = !settingsOpen;
      showSettings();
      if (settingsOpen) form.scrollIntoView({ block: "nearest" });
    });
    open.addEventListener("click", () => {
      if (open.getAttribute("aria-disabled") === "true") return;
      const values = { ...valuesOf(chosen) };
      send({ do: "open", kind: chosen, options: games.get(chosen)?.wire?.(values) ?? values });
    });

    const element = UI.h("main", { class: "screen choose" },
      UI.h("div", { class: "choose-body" },
        UI.h("h1", {}, t("choose.title")), group, form,
        UI.h("div", { class: "choose-foot" }, toggle, open)));
    select(chosen);
    return {
      id: "choose",
      element,
      update() {
        UI.attr(open, "aria-disabled", busy?.command === "open" ? "true" : null);
      },
    };
  }

  // --- the header of a table ----------------------------------------------------------------------

  function header() {
    const title = UI.h("h1");
    const detail = UI.h("span", { class: "bar-detail" });
    const status = UI.h("span", { class: "bar-status" });
    const actions = UI.h("div", { class: "bar-actions" });
    const element = UI.h("header", { class: "bar" }, title, detail, status, actions);
    return { element, title, detail, status, actions };
  }

  function summary(table) {
    const game = games.get(table.kind);
    const options = table.options && typeof table.options === "object" ? table.options : {};
    const ctx = context(table.kind);
    try {
      if (game?.summary) return game.summary(options, ctx);
    } catch (error) {
      console.error(error);
      return "";
    }
    return (game?.options || []).flatMap((spec) => {
      const value = options[spec.key];
      if (value === undefined) return [];
      let shown;
      if (spec.type === "choice") {
        const choice = spec.choices.find((c) => c.value === value);
        if (!choice) return [];
        shown = choice.text ?? I18n.t(table.kind, choice.label);
      } else if (spec.type === "toggle") {
        return value === true ? [I18n.t(table.kind, spec.label)] : [];
      } else if (typeof value === "number") shown = Chips.format(value);
      else return [];
      return [`${I18n.t(table.kind, spec.label)} ${shown}`];
    }).join(" · ");
  }

  function askToClose() {
    if (dialog.open) return;
    const keep = UI.h("button", { type: "button", class: "btn", on: { click: () => dialog.close() } }, t("close.keep"));
    const close = UI.h("button", { type: "button", class: "btn btn-danger", on: {
      click: () => {
        dialog.close();
        send({ do: "close" });
      },
    } }, t("close.button"));
    dialog.replaceChildren(
      UI.h("h2", { id: "close-question" }, t("close.question")),
      UI.h("p", {}, t("close.detail")),
      UI.h("div", { class: "dialog-actions" }, keep, close));
    dialog.showModal();
    keep.focus();
  }

  // --- lobby --------------------------------------------------------------------------------------

  function lobbyScreen(key) {
    const bar = header();
    const root = UI.h("div", { class: "lobby" });
    const table = Table.create(root, { layout: "ring" });
    const heading = UI.h("p", { class: "lobby-status", role: "status" });
    const count = UI.h("p", { class: "lobby-count" });
    const options = UI.h("p", { class: "lobby-options" });
    table.center.append(heading, count, options);
    const element = UI.h("main", { class: "screen" }, bar.element, root);

    function update() {
      const state = snapshot.table;
      const closed = state.phase === "closed";
      const host = snapshot.role === "host";
      const hostUser = state.id.host.user_id;
      const { min, max } = KINDS[state.kind] || { min: 1, max: 10 };
      const seated = state.players.length;

      UI.text(bar.title, t("game." + state.kind));
      UI.text(bar.detail, host ? t("host.own") : t("host.other", { name: userName(hostUser) }));
      UI.text(bar.status, closed ? t("closed.note") : "");
      Actions.update(bar.actions, closed
        ? [{ id: "new", label: t("closed.new"), tone: "primary", press: () => newTable(key) }]
        : host ? [{ id: "close", label: t("close.button"), tone: "quiet", press: askToClose }] : []);

      const seats = state.players.map((p) => ({
        id: "p" + p.id,
        name: isMe(p.user_id) ? t("you") : userName(p.user_id),
        me: p.id === snapshot.player,
      }));
      for (let i = seated; !closed && i < max; i++) {
        seats.push({ id: "free" + i, name: t("seat.free"), empty: true });
      }
      table.seats(seats);

      let status;
      if (closed) status = t("closed.note");
      else if (seated < min) status = t("lobby.need", { n: min - seated });
      else status = host ? t("lobby.ready") : t("lobby.wait", { name: userName(hostUser) });
      UI.text(heading, status);
      UI.text(count, closed ? "" : t("lobby.seats", { n: seated, max }));
      // Lines break between the options, never between a label and its number.
      UI.text(options, summary(state).split(" · ").map((part) => part.replaceAll(" ", "\u00a0")).join(" · "));

      const actions = [];
      const refusal = snapshot.join_refusal;
      if (!closed) {
        if (snapshot.player !== null) {
          actions.push({ id: "leave", label: t("lobby.leave"), disabled: busy?.command === "leave",
            press: () => send({ do: "leave" }) });
        } else if (refusal !== "already_seated") {
          const joining = busy?.command === "join";
          actions.push({ id: "join", label: joining ? t("lobby.joining") : t("lobby.join"),
            tone: host ? "plain" : "primary", disabled: joining || !snapshot.can_join,
            press: () => send({ do: "join" }) });
        }
        if (host) {
          actions.push({ id: "start", label: t("lobby.start"), tone: "primary",
            disabled: !snapshot.can_start || busy?.command === "start",
            press: () => send({ do: "start" }) });
        }
      }
      Actions.update(table.actions, actions);
      // Why there is no seat: already_seated (also on another device) included.
      const why = !closed && snapshot.player === null && refusal && refusal !== "not_allowed";
      UI.text(table.note, why ? t("refusal." + refusal) : "");
    }

    return { id: "lobby:" + key, element, update };
  }

  function newTable(key) {
    choosingAnew = key;
    render();
  }

  // --- a game -------------------------------------------------------------------------------------

  function context(kind, root) {
    return Object.freeze({
      kind,
      t: (key, values) => I18n.t(kind, key, values),
      send: (action) => {
        if (root && snapshot?.table?.phase === "running") send({ do: "act", action });
      },
      chips: (n) => Chips.format(n),
      name: (id) => {
        const user = names.get(id);
        if (user === undefined) return "?";
        return isMe(user) ? t("you") : userName(user);
      },
      remaining: (deadline) => Countdown.remaining(deadline),
      turn: (mine) => {
        root?.classList.toggle("my-turn", Boolean(mine));
        document.title = mine ? `${t("turn")} · ${t("game." + kind)}` : t("game." + kind);
      },
    });
  }

  function gameScreen(key, kind) {
    const bar = header();
    const game = games.get(kind);
    const root = UI.h("div", { class: `game game-${kind}` });
    const element = UI.h("main", { class: "screen" }, bar.element, root);
    let instance = null;
    let initial = true;
    let broken = false;

    function fail(error) {
      console.error(error);
      broken = true;
      root.replaceChildren(UI.h("p", { class: "calm" }, t(game ? "game.broken" : "game.unknown")));
    }

    function update() {
      const state = snapshot.table;
      const closed = state.phase === "closed";
      const host = snapshot.role === "host";
      const seated = snapshot.player !== null;

      UI.text(bar.title, t("game." + kind));
      UI.text(bar.detail, t("players.count", { n: state.players.length }));
      let status = "";
      if (closed) status = t("closed.note");
      else if (!seated) {
        status = t("watching");
        const why = snapshot.join_refusal;
        if (why === "table_full" || why === "encryption_required") status += " · " + t("refusal." + why);
      }
      UI.text(bar.status, status);
      UI.attr(bar.status, "title", status);
      const actions = [];
      if (closed) {
        actions.push({ id: "new", label: t("closed.new"), tone: "primary", press: () => newTable(key) });
      } else {
        if (!seated && snapshot.can_join) {
          const joining = busy?.command === "join";
          actions.push({ id: "join", label: joining ? t("lobby.joining") : t("lobby.join"), tone: "primary",
            disabled: joining, press: () => send({ do: "join" }) });
        }
        if (seated) {
          actions.push({ id: "leave", label: t("lobby.leave"), tone: "quiet", disabled: busy?.command === "leave",
            press: () => send({ do: "leave" }) });
        }
        if (host) actions.push({ id: "close", label: t("close.button"), tone: "quiet", press: askToClose });
      }
      Actions.update(bar.actions, actions);

      if (broken) return;
      root.classList.toggle("is-closed", closed);
      try {
        if (!game) throw new Error("no game " + kind);
        instance ??= game.mount(root, context(kind, root));
        if (closed) context(kind, root).turn(false);
        instance.update(state.public, closed ? null : snapshot.private ?? null, Object.freeze({
          tableId: key,
          seq: state.seq,
          role: snapshot.role,
          me: snapshot.player,
          players: state.players.map((p) => ({ id: p.id, userId: p.user_id,
            name: isMe(p.user_id) ? t("you") : userName(p.user_id), me: p.id === snapshot.player })),
          options: state.options,
          closed,
          initial,
          busy: busy !== null,
          refusal: snapshot.refusal,
          language: I18n.language(),
        }));
        initial = false;
      } catch (error) {
        fail(error);
      }
    }

    return {
      id: "game:" + key,
      element,
      update,
      leave() {
        try {
          instance?.unmount?.();
        } catch (error) {
          console.error(error);
        }
        document.title = "Games";
      },
    };
  }

  // --- what to show -------------------------------------------------------------------------------

  function waitingScreen(id, text) {
    return {
      id,
      element: UI.h("main", { class: "screen waiting" },
        UI.h("div", { class: "waiting-cards", "aria-hidden": "true" }, Cards.french(null), Cards.french(null)),
        UI.h("p", { role: "status" }, text)),
      update() {},
    };
  }

  function wanted() {
    if (snapshot === undefined) return ["wait", () => waitingScreen("wait", t("wait.connect"))];
    if (snapshot === null) {
      const id = hadCall ? "ended" : "wait";
      return [id, () => waitingScreen(id, t(hadCall ? "wait.ended" : "wait.connect"))];
    }
    const table = snapshot.table;
    if (!table) return ["choose", chooseScreen];
    const key = tableKey(table);
    if (table.phase === "closed" && choosingAnew === key) return ["choose", chooseScreen];
    // A table closed before it started has nothing to show but the lobby.
    if (table.phase === "lobby" || table.public === null) return ["lobby:" + key, () => lobbyScreen(key)];
    return ["game:" + key, () => gameScreen(key, table.kind)];
  }

  function drop() {
    screen?.leave?.();
    screen?.element.remove();
    screen = null;
  }

  function render() {
    const [id, make] = wanted();
    if (screen?.id !== id) {
      drop();
      screen = make();
      app.append(screen.element);
    }
    const table = snapshot?.table;
    if (dialog.open && (snapshot?.role !== "host" || !table || table.phase === "closed")) dialog.close();
    screen.update();
  }

  function receive(text) {
    let next;
    try {
      next = JSON.parse(text);
    } catch (error) {
      console.error(error);
      return;
    }
    snapshot = next;
    if (snapshot) {
      hadCall = true;
      const before = I18n.language();
      I18n.setLanguage(snapshot.language);
      document.documentElement.lang = I18n.language();
      if (I18n.language() !== before) {
        dialog.close();
        drop(); // built again, with the other texts
      }
      Countdown.offset = snapshot.offset_ms;
      const table = snapshot.table;
      if (table) {
        const key = tableKey(table);
        if (key !== namesTable) {
          names = new Map();
          namesTable = key;
          dialog.close();
        }
        for (const p of [...table.left, ...table.players]) names.set(p.id, p.user_id);
      }
    } else {
      dialog.close();
    }
    settle();
    render();
    const refusal = snapshot?.refusal;
    if (refusal && refusal.number !== shownRefusal) {
      shownRefusal = refusal.number;
      say(t("refusal." + refusal.code));
    }
  }

  return Object.freeze({
    register(kind, game) {
      games.set(kind, game);
    },
    start() {
      I18n.setLanguage(navigator.language);
      document.documentElement.lang = I18n.language();
      app = UI.h("div", { id: "app" });
      notice = UI.h("div", { id: "notice", role: "status", "aria-live": "polite" });
      dialog = UI.h("dialog", { "aria-labelledby": "close-question" });
      document.body.append(app, notice, dialog);
      render();
      window.diddy?.listen(receive);
    },
  });
})();
