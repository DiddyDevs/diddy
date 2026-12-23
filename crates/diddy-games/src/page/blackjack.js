"use strict";
// Blackjack (#833). The wire format is documented in ../blackjack.rs.
(() => {
  I18n.add("blackjack", /*messages*/{
    "blurb": ["Get closer to 21 than the bank", "Näher an 21 als die Bank"],
    "option.stack": ["Starting chips", "Startchips"],
    "option.min": ["Minimum bet", "Mindesteinsatz"],
    "option.max": ["Maximum bet", "Höchsteinsatz"],
    "option.bet": ["Seconds to bet", "Sekunden zum Setzen"],
    "option.move": ["Seconds per move", "Sekunden pro Zug"],
    "bank": ["Bank", "Bank"],
    "rules": ["Blackjack pays 3 to 2 · Bank stands on 17", "Blackjack zahlt 3 zu 2 · Bank hält ab 17"],
    "range": ["Bet {min} to {max}", "Einsatz {min} bis {max}"],
    "bets": ["Place your bets", "Einsätze bitte"],
    "next": ["Next round", "Nächste Runde"],
    "other": ["{name} to play", "{name} ist dran"],
    "hand": ["Hand {n} of {total}", "Hand {n} von {total}"],
    "soft": ["Soft {value}", "Soft {value}"],
    "ace": ["An ace counts as 11", "Ein Ass zählt als 11"],
    "stand": ["Stands", "Hält"],
    "bust": ["Bust", "Überkauft"],
    "blackjack": ["Blackjack", "Blackjack"],
    "win": ["Won", "Gewonnen"],
    "loss": ["Lost", "Verloren"],
    "draw": ["Draw", "Gleichstand"],
    "short.win": ["Won", "Sieg"],
    "short.loss": ["Lost", "Verlust"],
    "short.draw": ["Draw", "Remis"],
    "short.blackjack": ["BJ", "BJ"],
    "short.bust": ["Bust", "Über 21"],
    "short.stand": ["Stands", "Hält"],
    "out": ["Sitting out", "Setzt aus"],
    "waiting": ["Waiting", "Wartet"],
    "left": ["Left", "Weg"],
    "betting": ["Deciding", "Überlegt"],
    "placed": ["Bet placed", "Gesetzt"],
    "note.waiting": ["You can bet next round", "Du kannst ab der nächsten Runde setzen"],
    "note.out": ["You’re sitting out this round", "Du setzt diese Runde aus"],
    "note.watch": ["You’re watching this round", "Du schaust in dieser Runde zu"],
    "note.broke": ["Below the minimum bet", "Zu wenig für den Mindesteinsatz"],
    "add": ["Add {amount}", "{amount} hinzufügen"],
    "repeat": ["Repeat", "Wie zuvor"],
    "clear": ["Clear", "Zurücksetzen"],
    "bet": ["Bet", "Setzen"],
    "stake": ["Bet", "Einsatz"],
    "skip": ["Skip", "Aussetzen"],
    "rebuy": ["Rebuy", "Nachkaufen"],
    "act.hit": ["Hit", "Karte"],
    "act.stand": ["Stand", "Halten"],
    "act.double": ["Double", "Verdoppeln"],
    "act.split": ["Split", "Teilen"]
  }/*end messages*/);

  function wire(values) {
    const number = (key, fallback, min, max) => {
      const n = Number(values[key]);
      return Amount.clamp(Number.isFinite(n) && n > 0 ? Math.trunc(n) : fallback, min, max);
    };
    const stack = number("stack", 1000, 10, 1000000);
    const min = number("min_bet", 10, 1, stack);
    return { stack, min_bet: min, max_bet: number("max_bet", 500, min, 1000000),
      bet_seconds: number("bet_seconds", 20, 5, 600), move_seconds: number("move_seconds", 20, 5, 600) };
  }

  function mount(root, ctx) {
    const table = Table.create(root, { layout: "arc" });
    const { t, chips } = ctx;
    const ring = Countdown.ring();
    const status = UI.h("strong", { role: "status" });
    const bank = UI.h("div", { class: "bj-cards" });
    const bankValue = UI.h("strong");
    const dealer = UI.h("div", { class: "bj-bank" }, UI.h("span", {}, t("bank")), bankValue);
    const limits = UI.h("strong");
    const rules = UI.h("div", { class: "bj-rules" }, limits, UI.h("span", {}, t("rules")));
    table.top.append(dealer, bank, rules, UI.h("div", { class: "bj-clock" }, ring, status));

    const discs = UI.h("div", { class: "bj-discs" });
    const field = UI.h("input", { type: "text", inputmode: "numeric", class: "amount-field",
      "aria-label": t("amount.label"), autocomplete: "off" });
    const edit = UI.h("div");
    const betting = UI.h("div", { class: "bj-betting" }, discs, field, edit);
    let view;
    let draftRound;
    let amount = 0;

    const most = () => Math.min(view.pub.options.max_bet, view.me?.stack ?? 0);

    function choose(value) {
      amount = value;
      field.value = amount ? chips(amount) : "";
      controls();
    }

    field.addEventListener("input", () => {
      amount = Amount.parse(field.value) ?? 0;
      controls();
    });
    field.addEventListener("keydown", (event) => {
      if (event.key === "Enter") table.actions.querySelector('[data-key="b"]')?.click();
    });

    function controls() {
      const { pub, state, me } = view;
      const { round, turn, to_act: act, options } = pub;
      const deciding = !state.closed && me?.state === "betting" && pub.phase === "betting";
      const playing = !state.closed && act && act.player === me?.player;
      ctx.turn(Boolean(deciding || playing));
      const actions = [];
      const send = (msg) => {
        if (!state.busy && ctx.remaining(pub.deadline) > 0) ctx.send(msg);
      };
      const button = (id, key, msg, tone, detail, disabled) => actions.push({
        id, key, label: t(id), tone, detail, disabled: state.busy || disabled, press: () => send(msg),
      });

      if (deciding && !me.can_rebuy) {
        if (!betting.isConnected) table.amount.append(betting);
        const min = options.min_bet;
        const max = most();
        const valid = amount >= min && amount <= max;
        const repeat = me.last_bet;
        UI.attr(field, "aria-invalid", field.value && !valid ? "true" : null);
        field.placeholder = "0";
        const values = [...new Set([min, ...Chips.VALUES.filter((n) => n <= max)])].sort((a, b) => a - b);
        UI.keyed(discs, values.filter((v) => v >= min || v === 1 || v === 5).slice(0, 6), {
          key: (v) => v,
          create: (v) => UI.h("button", { type: "button", "aria-label": t("add", { amount: chips(v) }),
            // The button outlives this round, so it asks for the limit of the one it is pressed in.
            on: { click: () => { if (amount + v <= most()) choose(amount + v); } } }, Chips.disc(v)),
          update: (el, v) => UI.attr(el, "aria-disabled", amount + v > max ? "true" : null),
        });
        Actions.update(edit, [
          { id: "clear", label: t("clear"), key: "c", tone: "quiet", disabled: !field.value, press: () => choose(0) },
          { id: "repeat", label: t("repeat"), key: "r", detail: repeat ? chips(repeat) : "",
            disabled: !repeat || repeat > max, press: () => choose(repeat) },
        ]);
        button("bet", "b", { do: "bet", round, amount }, "turn", valid ? chips(amount) : "", !valid);
      } else betting.remove();
      if (deciding) {
        if (me.can_rebuy) button("rebuy", "b", { do: "rebuy", round }, "turn", chips(options.stack));
        button("skip", "s", { do: "skip", round }, "plain");
      }
      if (playing) {
        const keys = state.language === "de" ? ["k", "h", "v", "t"] : ["h", "s", "d", "p"];
        ["hit", "stand", "double", "split"].forEach((move, i) => {
          if (act.moves.includes(move)) button("act." + move, keys[i], { do: move, turn }, i ? "plain" : "turn");
        });
      }
      Actions.update(table.actions, actions);
    }

    function value(hand) {
      return hand.soft ? t("soft", { value: hand.value }) : String(hand.value);
    }

    function compact(n) {
      return n >= 10000 ? Chips.compact(n) : chips(n);
    }

    function result(hand, format, prefix = "") {
      if (!hand.result) return hand.state === "open" ? "" : t(prefix + hand.state);
      const net = hand.result.payout - hand.bet;
      const label = t(prefix + (hand.state === "bust" ? "bust" : hand.result.outcome));
      return label + " " + (net > 0 ? "+" : net < 0 ? "−" : "") + format(Math.abs(net));
    }

    // All hands are drawn from this snapshot. Only the motion depends on the last one.
    function hands(container, seat, large, animate) {
      const { pub } = view;
      const act = pub.to_act;
      const items = (seat?.hands || []).map((hand, i) => ({ hand, i }));
      UI.keyed(container, items, {
        key: ({ i }) => pub.round + "-" + i,
        create: () => UI.h("div", { class: "bj-hand" }, UI.h("div", { class: "bj-cards" }),
          UI.h("div", { class: "bj-score" }), UI.h("span", { class: "bj-stake" }, Chips.disc(5, { text: "" }), UI.h("span")),
          UI.h("strong", { class: "bj-result" }), UI.h("strong", { class: "bj-result bj-short" })),
        update: (el, { hand, i }) => {
          const [cards, score, stake, outcome, short] = el.children;
          const format = large ? chips : compact;
          const active = act?.player === seat.player && act.hand === i;
          el.classList.toggle("bj-active", active);
          el.dataset.state = hand.state;
          el.dataset.outcome = hand.result?.outcome || "";
          const before = cards.childElementCount;
          Cards.row(cards, hand.cards, { animate: false });
          cards.style.setProperty("--count", hand.cards.length);
          if (animate && !large) {
            for (let j = before; j < cards.childElementCount; j++) {
              Cards.deal(cards.children[j], bank, before ? 0 : 55 * (j * pub.seats.length + pub.seats.indexOf(seat)));
            }
          }
          UI.text(score, hand.state === "blackjack" && hand.result?.outcome === "draw" ? t("blackjack") : value(hand));
          UI.attr(score, "title", hand.soft ? t("ace") : null);
          UI.text(stake.lastChild, format(hand.bet));
          stake.title = t("stake") + " " + chips(hand.bet);
          UI.text(outcome, result(hand, format));
          UI.text(short, result(hand, format, "short."));
          el.title = [value(hand), hand.soft && t("ace"), stake.title, result(hand, chips)].filter(Boolean).join(" · ");
        },
      });
    }

    function draw(pub, state) {
      const me = pub.seats.find((s) => s.player === state.me && s.state !== "left");
      const act = pub.to_act;
      const bettingNow = pub.phase === "betting";
      const playing = pub.phase === "playing";
      const mine = act && act.player === me?.player;
      const animate = !state.initial && !state.closed && !Anim.reduced();
      const changedTurn = view?.pub.turn !== pub.turn;
      if (view?.pub.round !== pub.round) bank.replaceChildren();
      view = { pub, state, me };
      if (draftRound !== pub.round) {
        draftRound = pub.round;
        field.value = "";
        amount = 0;
      }
      root.dataset.phase = pub.phase;
      bank.hidden = dealer.hidden = bettingNow;
      rules.hidden = !bettingNow;
      const { min_bet: min, max_bet: max, bet_seconds: bets, move_seconds: moves } = pub.options;
      UI.text(limits, t("range", { min: chips(min), max: chips(max) }));
      Cards.row(bank, pub.bank.cards, { from: table.top, animate: animate && !mine });
      bank.style.setProperty("--count", pub.bank.cards.length);
      const natural = pub.bank.cards.length === 2 && pub.bank.value === 21;
      UI.text(bankValue, natural ? t("blackjack") : pub.bank.value > 21 ? t("bust") + " " + pub.bank.value : value(pub.bank));
      UI.attr(bankValue, "title", pub.bank.soft ? t("ace") : null);
      const name = act ? Array.from(ctx.name(act.player)) : [];
      const short = name.length > 14 ? name.slice(0, 13).join("") + "…" : name.join("");
      const now = mine ? t("turn") : act ? t("other", { name: short }) : "";
      UI.text(status, state.closed ? t("closed.note") : bettingNow ? t("bets") : playing ? now : t("next"));
      status.title = act && !mine ? t("other", { name: name.join("") }) : status.textContent;
      Countdown.set(ring, state.closed ? null : pub.deadline, bettingNow ? bets * 1000 : playing ? moves * 1000 : 7000);

      const seats = table.seats(pub.seats.map((s) => ({
        id: s.player, name: ctx.name(s.player), me: s === me, stack: s.stack,
        turn: !state.closed && act?.player === s.player,
        dim: ["out", "waiting", "left"].includes(s.state),
        state: s.state === "playing" ? "" : s.state === "bet" ? t("placed") : t(s.state),
      })));
      for (const seat of pub.seats) {
        const { element, cards, bet, plate } = seats.get(seat.player);
        const stack = plate.querySelector(".seat-stack");
        stack.title = chips(seat.stack);
        UI.text(stack, compact(seat.stack));
        element.dataset.state = seat.state;
        element.style.setProperty("--hands", Math.max(1, seat.hands.length));
        hands(cards, seat, false, animate);
        if (!bet.firstChild) bet.append(Chips.stack(0));
        Chips.set(bet.firstChild, bettingNow ? seat.bet : 0);
        if (bettingNow && seat.bet) {
          UI.text(bet.querySelector(".stack-label"), compact(seat.bet));
          bet.title = chips(seat.bet);
        }
      }
      if (changedTurn && act) {
        const active = seats.get(act.player)?.cards.querySelector(".bj-active");
        active?.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
      hands(table.hand, me, true, false);
      let note = "";
      if (!state.closed) {
        if (!me) note = t("note.watch");
        else if (me.state === "waiting") note = t("note.waiting");
        else if (me.state === "out") note = t("note.out");
        else if (me.can_rebuy) note = t("note.broke");
        else if (me.state === "bet") note = t("placed");
        else if (mine && me.hands.length === 1 && me.hands[0].soft) note = t("ace");
        else if (mine && me.hands.length > 1) note = t("hand", { n: act.hand + 1, total: me.hands.length });
      }
      UI.text(table.note, note);
      controls();
    }

    return { update(pub, priv, state) {
      if (pub?.bank && Array.isArray(pub.seats)) draw(pub, state);
    } };
  }

  Games.register("blackjack", {
    emblem: () => UI.h("span", { class: "emblem-cards" }, Cards.french("Ah"), Cards.french("Js")),
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 10, max: 1000000 },
      { key: "min_bet", type: "number", label: "option.min", default: 10, min: 1, max: 1000000 },
      { key: "max_bet", type: "number", label: "option.max", default: 500, min: 1, max: 1000000 },
      { key: "bet_seconds", type: "number", label: "option.bet", default: 20, min: 5, max: 600 },
      { key: "move_seconds", type: "number", label: "option.move", default: 20, min: 5, max: 600 },
    ],
    wire, mount,
  });
})();
