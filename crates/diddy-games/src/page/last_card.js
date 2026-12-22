"use strict";
// Last Card (#832). A placeholder until the game's page is written; the contract is in shell.js.
(() => {
  I18n.add("last_card", /*messages*/{
    "blurb": ["Match colour or number", "Farbe oder Zahl bedienen"],
    "soon": ["The table for this game is not drawn yet.", "Der Tisch für dieses Spiel wird noch gebaut."],
    "option.seconds": ["Seconds per move", "Sekunden pro Zug"],
    "option.target": ["Points to win (0: no end)", "Siegpunkte (0: ohne Ende)"]
  }/*end messages*/);

  Games.register("last_card", {
    emblem: () => UI.h("span", { class: "emblem-colours" }, UI.h("i"), UI.h("i"), UI.h("i")),
    options: [
      { key: "seconds", type: "choice", label: "option.seconds", default: 30,
        choices: [{ value: 15, text: "15" }, { value: 30, text: "30" }, { value: 60, text: "60" }] },
      { key: "target", type: "number", label: "option.target", default: 0, min: 0, max: 10000, step: 50 },
    ],
    mount(root, ctx) {
      const table = Table.create(root, { layout: "ring" });
      const name = UI.h("p", { class: "placeholder-name" }, I18n.t("shared", "game.last_card"));
      table.center.append(name, UI.h("p", { class: "placeholder-note" }, ctx.t("soon")));
      return {
        update(pub, priv, state) {
          table.seats(state.players.map((p) => ({ id: p.id, name: p.name, me: p.me })));
        },
      };
    },
  });
})();
