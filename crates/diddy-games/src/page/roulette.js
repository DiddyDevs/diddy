"use strict";
// Roulette (#834). A placeholder until the game's page is written; the contract is in shell.js.
(() => {
  I18n.add("roulette", /*messages*/{
    "blurb": ["European wheel, one zero", "Europäisch, mit einer Null"],
    "soon": ["The table for this game is not drawn yet.", "Der Tisch für dieses Spiel wird noch gebaut."],
    "option.stack": ["Stack", "Startchips"],
    "option.bet_seconds": ["Seconds to bet", "Sekunden zum Setzen"]
  }/*end messages*/);

  // Drawn here: alternating pockets around a hub.
  function wheel() {
    const pockets = [];
    for (let i = 0; i < 12; i++) {
      const at = (i * Math.PI) / 6;
      const to = ((i + 1) * Math.PI) / 6;
      const point = (a) => `${(20 + 18 * Math.cos(a)).toFixed(2)} ${(20 + 18 * Math.sin(a)).toFixed(2)}`;
      pockets.push(UI.svg("path", { d: `M20 20L${point(at)}A18 18 0 0 1 ${point(to)}z`,
        fill: i === 0 ? "#2f7d55" : i % 2 ? "#a83a43" : "#1d1e24" }));
    }
    return UI.svg("svg", { class: "emblem-wheel", viewBox: "0 0 40 40" }, pockets,
      UI.svg("circle", { cx: 20, cy: 20, r: 18.5, fill: "none", stroke: "#d9d6cc", "stroke-width": 1.5 }),
      UI.svg("circle", { cx: 20, cy: 20, r: 9, fill: "#2a2b33", stroke: "#d9d6cc", "stroke-width": 1 }),
      UI.svg("circle", { cx: 20, cy: 6, r: 2, fill: "#f4f1e8" }));
  }

  Games.register("roulette", {
    emblem: wheel,
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 100, max: 1000000, step: 100 },
      { key: "bet_seconds", type: "choice", label: "option.bet_seconds", default: 30,
        choices: [{ value: 15, text: "15" }, { value: 30, text: "30" }, { value: 60, text: "60" }] },
    ],
    mount(root, ctx) {
      const table = Table.create(root, { layout: "row" });
      const name = UI.h("p", { class: "placeholder-name" }, I18n.t("shared", "game.roulette"));
      table.center.append(name, UI.h("p", { class: "placeholder-note" }, ctx.t("soon")));
      return {
        update(pub, priv, state) {
          table.seats(state.players.map((p) => ({ id: p.id, name: p.name, me: p.me })));
        },
      };
    },
  });
})();
