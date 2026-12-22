"use strict";
// Playing cards, drawn here: no artwork from elsewhere.
//
// A card is an element `.card`; its width is `--card-w` (CSS, inherited; default 2.8em) and it is
// 1.4 times as high. Hidden cards show their back.
//
//   Cards.french(code, { highlight, dim }) -> element
//       code as the game sends it, rank then suit ("As", "Td"), or null for a face-down card.
//   Cards.set(element, code, { highlight, dim })
//       changes a French card; turning it up or down flips it.
//   Cards.custom({ front, back, label, hidden }) -> element
//       a card of a game's own design: `front` and `back` are nodes that fill the card
//       (no `back`: the French one). `label` names it for screen readers.
//   Cards.turn(element, hidden)                  turns a card of either kind, with the flip
//   Cards.mark(element, { highlight, dim })      works for both kinds
//   Cards.label(code) -> "Ace of spades" / "Pik-Ass"
//   Cards.deal(element, source, delay)
//       an element already in place arrives from `source` (the deck) and turns up if it is face up.
//   Cards.row(container, codes, { from, animate, highlight, dim })
//       cards side by side (board, bank), kept by position: new ones are dealt from `from`, ones
//       that change from null to a card flip. `highlight`/`dim`: (code, index) -> bool.
//   Cards.fan(container) -> { element, update(items, { from, animate }) }
//       one's own hand, overlapping as much as needed (20 cards and more). items:
//       { key, create() -> card element, update(element), label, press(), disabled, selected }
//       Without `press` the card is not a button. Arrow keys move between cards.
const Cards = (() => {
  // Suit shapes in a 24x24 box.
  const SUITS = {
    s: "M12 2C9 7 3 9.5 3 14.5c0 3 2.200 4.800 4.600 4.800 1.400 0 2.600-.6 3.400-1.700C10.800 19.800 10 21.300 8.500 22h7c-1.500-.7-2.300-2.200-2.500-4.400.8 1.100 2 1.700 3.400 1.700 2.400 0 4.600-1.800 4.600-4.800C21 9.500 15 7 12 2z",
    h: "M12 21.5C6 16.5 2.500 13 2.500 8.800 2.500 5.700 4.800 3.500 7.500 3.500c2 0 3.600 1.100 4.500 2.900.9-1.800 2.500-2.900 4.500-2.900 2.700 0 5 2.200 5 5.300 0 4.200-3.500 7.700-9.500 12.700z",
    d: "M12 1.800 20.200 12 12 22.200 3.800 12z",
    c: "M12 2.200a4.600 4.600 0 0 1 3.700 7.300 4.600 4.600 0 1 1-2.500 7.700c.1 2.200.9 4 2.500 4.8H8.300c1.600-.8 2.400-2.600 2.500-4.800a4.600 4.600 0 1 1-2.5-7.700A4.600 4.600 0 0 1 12 2.200z",
  };
  const RED = new Set(["h", "d"]);

  const parse = (code) => {
    const match = typeof code === "string" && /^([2-9TJQKA])([cdhs])$/.exec(code);
    return match ? { rank: match[1] === "T" ? "10" : match[1], suit: match[2] } : null;
  };

  function label(code) {
    const card = parse(code);
    if (!card) return I18n.t("shared", "card.hidden");
    const rank = I18n.has("shared", "card.rank." + card.rank)
      ? I18n.t("shared", "card.rank." + card.rank) : card.rank;
    return I18n.t("shared", "card.name", { rank, suit: I18n.t("shared", "card.suit." + card.suit) });
  }

  const pip = (suit, name) => UI.svg("svg", { class: name, viewBox: "0 0 24 24", "aria-hidden": "true" },
    UI.svg("path", { d: SUITS[suit] }));

  function shell(front, back) {
    return UI.h("div", { class: "card", role: "img" },
      UI.h("div", { class: "card-inner" },
        UI.h("div", { class: "card-front" }, front),
        UI.h("div", { class: "card-back" }, back ?? UI.h("div", { class: "card-pattern" }))));
  }

  function mark(element, { highlight, dim } = {}) {
    element.classList.toggle("is-highlight", Boolean(highlight));
    element.classList.toggle("is-dim", Boolean(dim));
  }

  // Cards on their way from the deck stay face down until they arrive.
  const flying = new WeakSet();

  function turn(element, hidden) {
    element.toggleAttribute("data-down", Boolean(hidden));
    if (!flying.has(element)) element.classList.toggle("is-hidden", Boolean(hidden));
  }

  function set(element, code, marks) {
    const card = parse(code);
    turn(element, !card);
    const name = label(card ? code : null);
    UI.attr(element, "aria-label", name);
    if (marks) mark(element, marks);
    // The face stays while the card turns down.
    if (card && element.dataset.code !== code) {
      element.dataset.code = code;
      const front = element.querySelector(".card-front");
      front.classList.toggle("is-red", RED.has(card.suit));
      front.classList.toggle("is-court", "JQKA".includes(card.rank));
      front.replaceChildren(
        UI.h("span", { class: "card-rank" }, card.rank),
        pip(card.suit, "card-corner"),
        pip(card.suit, "card-pip"));
    }
  }

  function french(code, marks) {
    const element = shell(null, null);
    set(element, code, marks);
    return element;
  }

  function custom({ front, back, label: name, hidden }) {
    front.classList.add("card-fill");
    back?.classList.add("card-fill");
    const element = shell(front, back);
    turn(element, hidden);
    UI.attr(element, "aria-label", name);
    return element;
  }

  function deal(element, source, delay = 0) {
    if (Anim.reduced() || !source) return;
    flying.add(element);
    element.classList.add("is-hidden", "no-turn");
    void element.offsetWidth; // face down at once, without turning there
    element.classList.remove("no-turn");
    Anim.from(element, source, { delay }).then(() => {
      flying.delete(element);
      element.classList.toggle("is-hidden", element.hasAttribute("data-down"));
    });
  }

  function row(container, codes, { from, animate = true, highlight, dim } = {}) {
    container.classList.add("card-row");
    let dealt = 0;
    UI.keyed(container, codes.map((code, i) => ({ code, i })), {
      key: (item) => item.i,
      create: (item) => french(item.code),
      update: (element, { code, i }, isNew) => {
        set(element, code, { highlight: highlight?.(code, i), dim: dim?.(code, i) });
        if (isNew && animate) deal(element, from, 90 * dealt++);
      },
    });
  }

  // How far apart the left edges of `count` cards are in `room`, and where the first one starts.
  function spread(count, room, width) {
    const step = count > 1 ? Math.min(width * 0.76, Math.max(0, room - width) / (count - 1)) : 0;
    return { step, start: Math.max(0, (room - width - step * (count - 1)) / 2) };
  }

  function fan(container) {
    const element = UI.h("div", { class: "fan", role: "group" });
    container.append(element);
    const items = new WeakMap();
    let current = [];

    function place() {
      const slots = Array.from(element.children);
      if (!slots.length) return;
      const width = slots[0].offsetWidth;
      const { step, start } = spread(slots.length, element.clientWidth, width);
      const bend = Math.min(5, slots.length - 1) / 5;
      slots.forEach((slot, i) => {
        const at = slots.length > 1 ? (2 * i) / (slots.length - 1) - 1 : 0;
        slot.style.left = `${start + step * i}px`;
        slot.style.setProperty("--turn", `${(at * 5 * bend).toFixed(2)}deg`);
        slot.style.setProperty("--drop", `${(at * at * 0.35 * bend).toFixed(3)}em`);
      });
    }

    new ResizeObserver(place).observe(element);

    element.addEventListener("keydown", (event) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      const buttons = Array.from(element.querySelectorAll("button"));
      const at = buttons.indexOf(document.activeElement);
      if (!step || at < 0) return;
      event.preventDefault();
      const next = buttons[(at + step + buttons.length) % buttons.length];
      buttons.forEach((b) => { b.tabIndex = b === next ? 0 : -1; });
      next.focus();
    });

    function create(item) {
      const slot = UI.h(item.press ? "button" : "div", { class: "fan-card", type: item.press ? "button" : null },
        item.create());
      slot.addEventListener("click", () => {
        const now = items.get(slot);
        if (now?.press && !now.disabled) now.press();
      });
      return slot;
    }

    function update(list, { from, animate = true } = {}) {
      current = list;
      let dealt = 0;
      const made = [];
      UI.keyed(element, current, {
        // A card that becomes playable or stops being one stays the same node.
        key: (item) => `${item.press ? "b" : "d"}:${item.key}`,
        create,
        update: (slot, item, isNew) => {
          items.set(slot, item);
          item.update?.(slot.firstElementChild);
          if (slot.tagName === "BUTTON") {
            UI.attr(slot, "aria-label", item.label ?? slot.firstElementChild.getAttribute("aria-label"));
            UI.attr(slot, "aria-disabled", item.disabled ? "true" : null);
            UI.attr(slot, "aria-pressed", item.selected === undefined ? null : String(Boolean(item.selected)));
          }
          slot.classList.toggle("is-selected", Boolean(item.selected));
          if (isNew && animate) made.push(slot);
        },
      });
      const buttons = Array.from(element.querySelectorAll("button"));
      if (buttons.length && !buttons.some((b) => b.tabIndex === 0 && b === document.activeElement)) {
        const home = buttons.find((b) => b === document.activeElement) ?? buttons[0];
        buttons.forEach((b) => { b.tabIndex = b === home ? 0 : -1; });
      }
      place();
      for (const slot of made) deal(slot.firstElementChild, from, 70 * dealt++);
    }

    return Object.freeze({ element, update });
  }

  return Object.freeze({ french, set, custom, turn, mark, label, deal, row, fan, spread, parse });
})();
