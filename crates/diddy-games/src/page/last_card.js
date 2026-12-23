"use strict";
// Last Card (#832): the table, the hand and an own card design. The contract is in shell.js.
(() => {
  I18n.add("last_card", /*messages*/{
    "blurb": ["Match colour or number", "Farbe oder Zahl bedienen"],
    "coral": ["Coral", "Koralle"],
    "amber": ["Amber", "Bernstein"],
    "teal": ["Teal", "Petrol"],
    "violet": ["Violet", "Violett"],
    "s": ["Skip", "Aussetzen"],
    "r": ["Reverse", "Richtungswechsel"],
    "d": ["Draw two", "Zieh zwei"],
    "w": ["Wild", "Farbwahl"],
    "w4": ["Wild draw four", "Farbwahl und zieh vier"],
    "choose": ["Choose a colour", "Wähle eine Farbe"],
    "cancel": ["Cancel", "Abbrechen"],
    "follow": ["Follow", "Farbe"],
    "clockwise": ["Clockwise", "Im Uhrzeigersinn"],
    "counter": ["Counterclockwise", "Gegen den Uhrzeigersinn"],
    "draw": ["Draw", "Ziehen"],
    "pass": ["Pass", "Passen"],
    "after": ["Play the drawn card or pass", "Gezogene Karte spielen oder passen"],
    "call": ["Last card!", "Letzte Karte!"],
    "with": ["Call “Last card!” with my play", "Beim Spielen „Letzte Karte!“ rufen"],
    "catch": ["Catch", "Erwischt!"],
    "caught": ["Caught", "Erwischt"],
    "skipped": ["Skipped", "Ausgesetzt"],
    "passed": ["Passed", "Gepasst"],
    "timeout": ["Time up", "Zeit um"],
    "cards": ["{n} cards", "{n} Karten"],
    "cards.one": ["1 card", "1 Karte"],
    "score": ["{n} pts", "{n} Pkt."],
    "waiting": ["Next round", "Nächste Runde"],
    "spectate": ["Watching · No hand", "Du schaust zu und hast keine Karten"],
    "joining": ["You’ll get cards next round", "Du bekommst in der nächsten Runde Karten"],
    "loading": ["Waiting for your cards", "Warte auf deine Karten"],
    "few": ["Waiting for a second player", "Warte auf einen zweiten Spieler"],
    "aborted": ["Round ended without a winner", "Runde ohne Sieger beendet"],
    "round": ["Round winner", "Rundensieg"],
    "match": ["Match winner", "Gesamtsieg"],
    "next": ["Next deal", "Neue Karten"],
    "rules": ["Rules", "Regeln"],
    "rule.play": ["Match the colour, number or symbol, or play a wild to choose a colour. You can play +4 only if you have no card of the current colour. Instead you may draw once, then play that card or pass.", "Lege die passende Farbe, Zahl oder das passende Symbol. Mit einer Farbwahl bestimmst du die Farbe. +4 geht nur, wenn du keine Karte der aktuellen Farbe hast. Du kannst auch einmal ziehen und diese Karte spielen oder passen."],
    "rule.moves": ["The double bar skips a turn. Arrows reverse play (skip with two players). +2 and +4 make the next player draw and miss a turn.", "Der Doppelbalken lässt den Nächsten aussetzen. Pfeile ändern die Richtung (zu zweit wie Aussetzen). Bei +2 und +4 muss der Nächste ziehen und aussetzen."],
    "rule.call": ["Call “Last card!” as you play down to one or right afterwards. Get caught before the next move and you draw two.", "Ruf „Letzte Karte!“, wenn du die vorletzte Karte spielst, oder direkt danach. Wirst du vor dem nächsten Zug erwischt, ziehst du zwei."],
    "rule.win": ["Empty your hand to score the cards left in other hands. Numbers count face value, actions 20, wilds 50. A target of 0 keeps the game going.", "Wer zuerst keine Karten mehr hat, bekommt die Punkte der übrigen Karten. Zahlen zählen ihren Wert, Aktionen 20, Farbwahlkarten 50. Bei einem Ziel von 0 spielt ihr endlos weiter."],
    "option.seconds": ["Seconds per move", "Sekunden pro Zug"],
    "option.target": ["Points to win (0: no end)", "Siegpunkte (0: ohne Ende)"]
  }/*end messages*/);

  const { h, svg, text, attr } = UI;
  const colours = { c: "coral", a: "amber", t: "teal", v: "violet" };
  const paper = "#fff6e3";
  const ink = "#29253c";

  // Each suit is also the frame around the large rank.
  function shape(suit, fill) {
    const paths = {
      c: "M0 -43A43 43 0 1 1 0 43A43 43 0 1 1 0 -43",
      a: "M0 -49L46 0 0 49 -46 0Z",
      t: "M-40 -23L0 -46 40 -23 40 23 0 46 -40 23Z",
      v: "M-39 -39H39V39H-39Z",
      w: "M0 -46Q8 -9 45 0Q8 9 0 46Q-8 9 -45 0Q-8 -9 0 -46",
    };
    return svg("path", { d: paths[suit], fill });
  }

  function symbol(rank, fill) {
    const paths = {
      s: "M-16 -19H-5V19H-16Z M5 -19H16V19H5Z",
      r: "M-20 -13H5V-22L22 -8 5 5V-4H-20Z M20 13H-5V22L-22 8 -5 -5V4H20Z",
    };
    if (paths[rank]) return svg("path", { d: paths[rank], fill });
    if (rank === "w") return shape("w", fill);
    const plus = rank === "d" || rank === "w4";
    return svg("text", { y: plus ? 13 : 20, fill, "text-anchor": "middle",
      "font-size": plus ? 36 : 56, "font-weight": 800, "letter-spacing": -2 },
      plus ? (rank === "d" ? "+2" : "+4") : rank);
  }

  function card(code, t) {
    const back = svg("svg", { viewBox: "0 0 100 140" },
      svg("rect", { width: 100, height: 140, fill: ink }),
      ...Array.from({ length: 15 }, (_, i) => svg("g", {
        transform: `translate(${18 + i % 3 * 32} ${14 + Math.floor(i / 3) * 28}) scale(.32)`,
      }, shape(i % 2 ? "a" : "w", i % 2 ? "#716985" : paper))));
    if (!code) return Cards.custom({ front: h("div"), back, hidden: true, label: t("card.hidden") });
    const [suit, value] = code;
    const wild = suit === "w";
    const rank = wild ? code : value;
    const label = wild ? t(code) : t(colours[suit]) + " " + (/\d/.test(value) ? value : t(value));
    const front = svg("svg", { viewBox: "0 0 100 140", class: "lc-face", "data-suit": suit },
      svg("rect", { x: 4, y: 4, width: 92, height: 132, rx: 7, fill: "currentColor" }),
      svg("g", { transform: "translate(20 22) scale(.51)" }, symbol(rank, paper)),
      svg("g", { transform: "translate(50 74)" },
        !wild && shape(suit, paper), symbol(rank, wild ? paper : ink)),
      svg("g", { transform: "translate(82 121) scale(.22)" }, shape(suit, paper)));
    return Cards.custom({ front, back, label });
  }

  function mount(root, ctx) {
    const { t, name, send } = ctx;
    const table = Table.create(root);
    const fan = Cards.fan(table.hand);
    const pileSize = h("b");
    const pile = h("button", { class: "lc-pile" }, card(null, t), pileSize);
    const top = h("div", { class: "lc-top" });
    const direction = h("span", { class: "lc-direction", role: "img" });
    const colour = h("strong");
    const mark = svg("svg", { viewBox: "-50 -50 100 100", "aria-hidden": true });
    const follow = h("div", { class: "lc-follow" }, h("span", {}, t("follow")), mark, colour);
    const board = h("div", { class: "lc-board" }, direction, pile, top, follow);
    const winner = h("strong");
    const outcome = h("div", { class: "lc-result" }, h("span"), winner, h("b"));
    table.center.append(board, outcome);

    const rules = h("dialog", { "aria-label": t("rules") }, h("h2", {}, t("rules")),
      ...["play", "moves", "call", "win"].map(key => h("p", {}, t("rule." + key))),
      h("div", { class: "dialog-actions" }, h("button", { class: "btn", on: { click: () => rules.close() } }, "OK")));
    const check = h("input", { type: "checkbox" });
    const call = h("label", { class: "lc-call" }, check, t("with"));
    const next = Countdown.ring();
    const note = h("span");
    table.amount.append(call);
    table.note.append(note, next);
    const picker = h("dialog", { "aria-label": t("choose") }, h("h2", {}, t("choose")),
      h("div", { class: "lc-choices" }, Object.entries(colours).map(([suit, key], i) =>
        h("button", { class: "btn", data: { suit }, on: { click: () => choose(key) } },
          svg("svg", { viewBox: "-50 -50 100 100" }, shape(suit, "currentColor")), t(key), h("kbd", {}, String(i + 1))))),
      h("div", { class: "dialog-actions" }, h("button", { class: "btn", on: { click: () => picker.close() } }, t("cancel"))));
    root.append(rules, picker);
    let pending;
    picker.addEventListener("keydown", event => {
      if (/^[1-4]$/.test(event.key)) choose(Object.values(colours)[Number(event.key) - 1]);
    });
    function choose(value) {
      if (!picker.open) return;
      picker.close();
      send({ ...pending, colour: value });
    }

    function play(code, turn) {
      const action = { do: "play", turn, card: code };
      if (!call.hidden && check.checked) action.call = true;
      if (code.startsWith("w")) {
        pending = action;
        picker.showModal();
      } else send(action);
    }

    let seen;
    function event(last, seats, initial) {
      if (!last || seen === last.seq) return;
      seen = last.seq;
      if (initial) return;
      const played = last.event === "played";
      const seat = seats.get(played ? last.hit : last.player);
      if (played) {
        const source = seats.get(last.player)?.plate;
        if (board.hidden) Anim.fly(h("div", { class: "game-last_card" }, card(last.card, t)), source, outcome);
        else Anim.from(top.firstChild, source);
      }
      if (!seat) return;
      const count = last.event === "drew" ? 1 : last.drew || 0;
      for (let i = 0; i < Math.min(count, 4); ++i) {
        Anim.fly(h("div", { class: "game-last_card" }, card(null, t)), pile, seat.plate, { delay: i * 55 });
      }
      const key = played ? (count ? null : "skipped") : last.timeout ? "timeout" : last.event;
      const hint = ["caught", "passed", "timeout", "skipped"].includes(key) ? t(key) : "";
      if (!hint && !count) return;
      seat.plate.querySelector(".lc-flash")?.remove();
      const flash = h("span", { class: "lc-flash" }, hint, count ? " +" + count : "");
      seat.plate.append(flash);
      setTimeout(() => flash.remove(), 1500);
    }

    let previousTurn;
    let held = []; // the hand this device last got in this round
    let wasOver = false;
    function update(pub, priv, state) {
      const me = pub.seats.find(s => s.player === state.me);
      const over = pub.phase === "over";
      const active = !over && !state.closed && me?.playing;
      const mine = active && pub.current === state.me;
      ctx.turn(mine);
      const canPlay = mine && priv?.playable.length;
      call.hidden = !(canPlay && priv.hand.length === 2);
      if (previousTurn !== pub.turn || call.hidden) check.checked = false;
      previousTurn = pub.turn;
      if (picker.open && (!canPlay || pending.turn !== pub.turn || state.busy ||
          !priv.playable.includes(pending.card))) picker.close();

      const seats = table.seats(pub.seats.map(s => {
        const turn = !state.closed && pub.current === s.player;
        const rank = 1 + pub.seats.filter(other => other.points > s.points).length;
        return { id: s.player, name: name(s.player), me: s === me, dim: !s.playing, turn,
          deadline: turn ? pub.deadline : null, total: pub.seconds * 1000,
          stack: over ? rank : s.playing ? s.cards : null, state: t("score", { n: s.points }) };
      }));
      for (const s of pub.seats) {
        const { plate } = seats.get(s.player);
        plate.classList.toggle("lc-called", !over && s.called);
        plate.classList.toggle("lc-exposed", pub.catch === s.player);
        const info = s.playing ? t("cards", { n: s.cards }) : t("waiting");
        attr(plate, "title", [name(s.player), info, t("score", { n: s.points }),
          s.called && t("call")].filter(Boolean).join(" · "));
        attr(plate.querySelector(".seat-stack"), "aria-label", over ? null : info + (s.called ? " · " + t("call") : ""));
      }

      root.classList.toggle("lc-over", over);
      board.hidden = over;
      outcome.hidden = !over;
      if (over) {
        const result = pub.result;
        outcome.classList.toggle("lc-match", result.match);
        text(outcome.firstChild, result.winner == null ? t("aborted") : t(result.match ? "match" : "round"));
        text(winner, result.winner == null ? "" : name(result.winner));
        winner.title = winner.textContent;
        text(outcome.lastChild, result.winner == null ? "" : "+" + t("score", { n: result.points }));
      }
      if (top.dataset.code !== pub.top) {
        top.dataset.code = pub.top;
        top.replaceChildren(card(pub.top, t));
      }
      text(direction, pub.direction === 1 ? "↻" : "↺");
      direction.title = t(pub.direction === 1 ? "clockwise" : "counter");
      attr(direction, "aria-label", direction.title);
      text(colour, t(pub.colour));
      if (follow.dataset.suit !== pub.colour[0]) {
        follow.dataset.suit = pub.colour[0];
        mark.replaceChildren(shape(pub.colour[0], "currentColor"));
      }
      text(pileSize, pub.draw_pile);
      attr(pile, "aria-label", t("draw") + " · " + t("cards", { n: pub.draw_pile }));
      const draw = () => send({ do: "draw", turn: pub.turn });
      const canDraw = mine && !pub.drawn && !state.busy;
      pile.onclick = canDraw ? draw : null;
      attr(pile, "aria-disabled", canDraw ? null : "true");

      // After every move the table arrives a moment before the hand that goes with it. Until then
      // the last hand stays in sight, but nothing in it can be played.
      if (priv) held = priv.hand;
      else if (!me?.playing || state.closed || (wasOver && !over)) held = [];
      wasOver = over;
      const copies = new Map();
      fan.update(held.map((code, index) => {
        const copy = copies.get(code) || 0;
        copies.set(code, copy + 1);
        const playable = canPlay && priv.playable.includes(code) &&
          (!pub.drawn || index === priv.hand.lastIndexOf(priv.drawn));
        return { key: code + ":" + copy, create: () => card(code, t),
          disabled: !playable || state.busy, press: () => play(code, pub.turn) };
      }), { animate: false });
      table.hand.hidden = !held.length;
      const message = state.closed ? "" : over ? (pub.deadline ? "next" : "few")
        : !me ? "spectate" : !me.playing ? "joining" : !priv && !held.length ? "loading"
        : mine ? (pub.drawn ? "after" : "turn") : "";
      text(note, message ? t(message) : "");
      table.note.hidden = !message;
      Countdown.set(next, over && !state.closed ? pub.deadline : null);

      const actions = [];
      if (active && pub.catch != null) {
        const own = pub.catch === state.me;
        actions.push({ id: "claim", label: t(own ? "call" : "catch"), key: "c", tone: "primary",
          disabled: state.busy, press: () => send(own ? { do: "call" } : { do: "catch", player: pub.catch }) });
      }
      if (mine) actions.push(pub.drawn
        ? { id: "pass", label: t("pass"), key: "p", disabled: state.busy,
          press: () => send({ do: "pass", turn: pub.turn }) }
        : { id: "draw", label: t("draw"), key: "d", disabled: !canDraw, tone: canPlay ? "plain" : "turn", press: draw });
      actions.push({ id: "rules", label: t("rules"), tone: "quiet", press: () => rules.showModal() });
      Actions.update(table.actions, actions);
      event(pub.last, seats, state.initial);
    }
    return { update };
  }

  Games.register("last_card", {
    emblem: () => h("span", { class: "emblem-colours" }, h("i"), h("i"), h("i")),
    options: [
      { key: "seconds", type: "number", label: "option.seconds", default: 30, min: 5, max: 300, step: 1 },
      { key: "target", type: "number", label: "option.target", default: 0, min: 0, max: 10000, step: 1 },
    ],
    mount,
  });
})();
