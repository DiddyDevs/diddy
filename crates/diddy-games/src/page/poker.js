"use strict";
// Poker (#831). A placeholder until the game's page is written; the contract is in shell.js.
(() => {
  I18n.add("poker", /*messages*/{
    "blurb": ["Texas Hold'em, no limit", "Texas Hold'em ohne Limit"],
    "soon": ["The table for this game is not drawn yet.", "Der Tisch für dieses Spiel wird noch gebaut."],
    "option.stack": ["Stack", "Startchips"],
    "option.small": ["Small blind", "Small Blind"],
    "option.big": ["Big blind", "Big Blind"],
    "option.seconds": ["Seconds per move", "Sekunden pro Zug"]
  }/*end messages*/);

  Games.register("poker", {
    emblem: () => UI.h("span", { class: "emblem-cards" }, Cards.french("As"), Cards.french("Kh")),
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 10, max: 1000000, step: 100 },
      { key: "small_blind", type: "number", label: "option.small", default: 5, min: 1, max: 500000 },
      { key: "big_blind", type: "number", label: "option.big", default: 10, min: 1, max: 500000 },
      { key: "move_seconds", type: "choice", label: "option.seconds", default: 30,
        choices: [{ value: 15, text: "15" }, { value: 30, text: "30" }, { value: 60, text: "60" }] },
    ],
    mount(root, ctx) {
      const table = Table.create(root, { layout: "ring" });
      const name = UI.h("p", { class: "placeholder-name" }, I18n.t("shared", "game.poker"));
      table.center.append(name, UI.h("p", { class: "placeholder-note" }, ctx.t("soon")));
      return {
        update(pub, priv, state) {
          table.seats(state.players.map((p) => ({ id: p.id, name: p.name, me: p.me })));
        },
      };
    },
  });
})();
