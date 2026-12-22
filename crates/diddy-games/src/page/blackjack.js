"use strict";
// Blackjack (#833). A placeholder until the game's page is written; the contract is in shell.js.
(() => {
  I18n.add("blackjack", /*messages*/{
    "blurb": ["Get closer to 21 than the bank", "Näher an 21 als die Bank"],
    "soon": ["The table for this game is not drawn yet.", "Der Tisch für dieses Spiel wird noch gebaut."],
    "option.stack": ["Stack", "Startchips"],
    "option.bet": ["Smallest bet", "Mindesteinsatz"]
  }/*end messages*/);

  Games.register("blackjack", {
    emblem: () => UI.h("span", { class: "emblem-cards" }, Cards.french("Ah"), Cards.french("Js")),
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 100, max: 1000000, step: 100 },
      { key: "min_bet", type: "number", label: "option.bet", default: 10, min: 1, max: 10000, step: 5 },
    ],
    mount(root, ctx) {
      const table = Table.create(root, { layout: "arc" });
      const name = UI.h("p", { class: "placeholder-name" }, I18n.t("shared", "game.blackjack"));
      table.center.append(name, UI.h("p", { class: "placeholder-note" }, ctx.t("soon")));
      return {
        update(pub, priv, state) {
          table.seats(state.players.map((p) => ({ id: p.id, name: p.name, me: p.me })));
        },
      };
    },
  });
})();
