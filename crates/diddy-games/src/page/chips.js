"use strict";
// Chips and amounts.
//
//   Chips.format(n)          "12,500" / "12.500", in the language
//   Chips.compact(n)         short, for a single chip: "500", "1k", "2.5k" / "2,5k", "1M"
//   Chips.disc(value, { color, text }) -> element
//       one chip seen from above, sized 1em x font-size of its container; its colour is that of
//       its value unless `color` is given (e.g. UI.color(player)), its text the compact value
//       unless `text` is given ("" for none).
//   Chips.stack(amount, { label }) -> element     a small pile worth `amount`, with the number
//                                                 next to it unless label is false
//   Chips.set(stackElement, amount)               0 shows nothing
//   Chips.fly(from, to, amount, options)          a pile travels, e.g. bet -> pot (see Anim.fly)
//   Chips.VALUES                                  the chip values, smallest first
//
//   Amount.create({ min, max, step, value, presets, onChange(n), onSubmit(n) }) ->
//       { element, update({ min, max, step, value, presets }), value() }
//       A field, a slider and quick steps for a bet. presets: [{ id, label, value }]. The value
//       always lies in [min, max]. update() keeps what is being typed; `value` there replaces
//       the chosen amount (leave it out to keep it). Enter in the field calls onSubmit.
const Chips = (() => {
  const VALUES = [1, 5, 25, 100, 500, 1000, 5000, 25000];
  const COLORS = ["#d9d6cc", "#b4434b", "#3d70a8", "#26272e", "#b9752f", "#c9a42c", "#7d4f3c", "#2e8288"];
  const colorOf = (value) => COLORS[Math.max(0, VALUES.findLastIndex((v) => v <= value))];
  const locale = () => (I18n.language() === "de" ? "de-DE" : "en-US");

  const format = (n) => new Intl.NumberFormat(locale()).format(Math.trunc(Number(n) || 0));

  function compact(n) {
    const value = Math.trunc(Number(n) || 0);
    const [size, unit] = value >= 1e9 ? [1e9, "G"] : value >= 1e6 ? [1e6, "M"] : value >= 1000 ? [1000, "k"] : [1, ""];
    // Rounded down: never show more than there is.
    const parts = value >= 100 * size ? 1 : 10;
    const short = Math.floor((value / size) * parts) / parts;
    return new Intl.NumberFormat(locale(), { maximumFractionDigits: 1, useGrouping: false })
      .format(short) + unit;
  }

  function disc(value, { color, text } = {}) {
    const shown = text ?? compact(value);
    return UI.h("span", { class: "chip" },
      UI.svg("svg", { viewBox: "0 0 40 40", "aria-hidden": "true" },
        UI.svg("circle", { cx: 20, cy: 20, r: 19, fill: color || colorOf(value) }),
        UI.svg("circle", { class: "chip-edge", cx: 20, cy: 20, r: 16.5 }),
        UI.svg("circle", { class: "chip-face", cx: 20, cy: 20, r: 12 })),
      UI.h("span", { class: "chip-text", "data-length": shown.length }, shown));
  }

  // Which chips make up a pile: at most three columns of the largest values, six high.
  function columns(amount) {
    let left = Math.max(0, Math.trunc(amount));
    const found = [];
    for (let i = VALUES.length - 1; i >= 0 && found.length < 3; i--) {
      const count = Math.floor(left / VALUES[i]);
      if (count > 0) {
        found.push({ value: VALUES[i], count: Math.min(6, count) });
        left %= VALUES[i];
      }
    }
    return found;
  }

  function pile(amount) {
    const made = columns(amount);
    const width = Math.max(1, made.length) * 22;
    const picture = UI.svg("svg", { class: "pile", viewBox: `0 0 ${width} 34`, "aria-hidden": "true",
      width: `${(width / 22) * 1.35}em` });
    made.forEach(({ value, count }, column) => {
      const x = column * 22 + 11;
      for (let i = 0; i < count; i++) {
        const y = 27 - i * 3.6;
        picture.append(
          UI.svg("path", { d: `M${x - 10} ${y}v3.6a10 4.6 0 0 0 20 0v-3.6`, fill: colorOf(value), class: "pile-side" }),
          UI.svg("path", { d: `M${x - 5} ${y + 4}v3.4M${x + 5} ${y + 4}v3.4`, class: "pile-notch" }),
          UI.svg("ellipse", { cx: x, cy: y, rx: 10, ry: 4.6, fill: colorOf(value), class: "pile-top" }));
      }
    });
    return picture;
  }

  function set(element, amount) {
    const value = Math.max(0, Math.trunc(Number(amount) || 0));
    element.hidden = value === 0;
    if (element.dataset.amount === String(value)) return;
    element.dataset.amount = String(value);
    element.querySelector(".pile").replaceWith(pile(value));
    const text = I18n.t("shared", "chips.label", { n: value, amount: format(value) });
    UI.attr(element, "aria-label", text);
    const label = element.querySelector(".stack-label");
    if (label) UI.text(label, format(value));
  }

  function stack(amount, { label = true } = {}) {
    const element = UI.h("span", { class: "stack", role: "img" }, pile(0),
      label ? UI.h("span", { class: "stack-label" }) : null);
    set(element, amount);
    return element;
  }

  return Object.freeze({
    VALUES,
    format,
    compact,
    columns,
    disc,
    stack,
    set,
    fly: (from, to, amount, options) => Anim.fly(stack(amount, { label: false }), from, to, options),
  });
})();

const Amount = (() => {
  const clamp = (value, min, max) => Math.min(Math.max(value, min), Math.max(min, max));
  /** The number typed, with any grouping the language writes; null if there is none. */
  const parse = (text) => {
    const digits = String(text).replace(/[\s.,']/g, "");
    return /^\d{1,15}$/.test(digits) ? Number(digits) : null;
  };

  function create(options) {
    let { min = 0, max = 0, step = 1, value = min, presets = [] } = options;
    const t = (key) => I18n.t("shared", key);
    const field = UI.h("input", { type: "text", inputmode: "numeric", class: "amount-field",
      "aria-label": t("amount.label"), autocomplete: "off" });
    const slider = UI.h("input", { type: "range", class: "amount-slider", "aria-label": t("amount.label") });
    const less = UI.h("button", { type: "button", class: "btn btn-step", "aria-label": t("amount.less") }, "−");
    const more = UI.h("button", { type: "button", class: "btn btn-step", "aria-label": t("amount.more") }, "+");
    const quick = UI.h("div", { class: "amount-presets" });
    const element = UI.h("div", { class: "amount" },
      quick, UI.h("div", { class: "amount-row" }, less, field, more, slider));

    function show(typing) {
      // While someone types, their text stands.
      if (!typing && !(document.activeElement === field && field.dataset.dirty)) {
        field.value = Chips.format(value);
      }
      slider.min = String(min);
      slider.max = String(Math.max(min, max));
      slider.step = "1";
      slider.value = String(value);
      slider.setAttribute("aria-valuetext", Chips.format(value));
      UI.attr(less, "aria-disabled", value <= min ? "true" : null);
      UI.attr(more, "aria-disabled", value >= max ? "true" : null);
    }

    function choose(next, typing) {
      const before = value;
      value = clamp(Math.round(next), min, max);
      show(typing);
      if (value !== before) options.onChange?.(value);
    }

    function commit() {
      delete field.dataset.dirty;
      choose(parse(field.value) ?? value);
      field.value = Chips.format(value);
    }

    field.addEventListener("input", () => {
      field.dataset.dirty = "1";
      const typed = parse(field.value);
      // Below the minimum it is probably not finished yet.
      if (typed !== null && typed >= min) choose(typed, true);
    });
    field.addEventListener("change", commit);
    field.addEventListener("blur", commit);
    field.addEventListener("keydown", (event) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      commit();
      options.onSubmit?.(value);
    });
    // The slider moves in whole steps from the minimum, and always reaches the maximum.
    slider.addEventListener("input", () => {
      const raw = Number(slider.value);
      const stepped = min + Math.round((raw - min) / step) * step;
      delete field.dataset.dirty;
      choose(raw >= max ? max : stepped);
    });
    less.addEventListener("click", () => { delete field.dataset.dirty; choose(value - step); });
    more.addEventListener("click", () => { delete field.dataset.dirty; choose(value + step); });

    function showPresets() {
      Actions.update(quick, presets.map((preset) => ({
        id: preset.id,
        label: preset.label,
        tone: "preset",
        press: () => {
          delete field.dataset.dirty;
          choose(preset.value);
        },
      })));
    }

    function update(next) {
      ({ min = min, max = max, step = step, presets = presets } = next);
      const before = value;
      value = clamp(next.value ?? value, min, max);
      if (next.value !== undefined) delete field.dataset.dirty;
      show(false);
      showPresets();
      if (value !== before && next.value === undefined) options.onChange?.(value);
    }

    value = clamp(value, min, max);
    show(false);
    showPresets();
    return Object.freeze({ element, update, value: () => value });
  }

  return Object.freeze({ create, clamp, parse });
})();
