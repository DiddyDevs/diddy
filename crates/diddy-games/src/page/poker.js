"use strict";
// Poker (#831): the table of no-limit Texas Hold'em. The options, actions and views are in the
// module docs of ../poker.rs.

// What the page works out from the views, without a DOM (checked by dev.html#check).
const PokerRules = (() => {
  const whole = (value, fallback) => (Number.isFinite(Number(value)) && Number(value) > 0
    ? Math.trunc(Number(value)) : fallback);
  const clamp = (value, min, max) => Math.min(Math.max(value, min), max);

  /** The table's options from the form: always ones the rules take, so Start is never refused. */
  function options(values) {
    const stack = clamp(whole(values.stack, 1000), 10, 1000000);
    const big = clamp(whole(values.big_blind, 10), 1, Math.floor(stack / 2));
    const small = clamp(whole(values.small_blind, 5), 1, big);
    const seconds = clamp(whole(values.move_seconds, 30), 5, 600);
    return { stack, small_blind: small, big_blind: big, move_seconds: seconds };
  }

  /** What `me` may do now, or null when it is not their turn. */
  function offer(pub, me) {
    const act = pub.to_act;
    if (!act || pub.state === "over" || me === null || act.player !== me) return null;
    const seat = pub.seats.find((s) => s.player === me);
    if (!seat) return null;
    const owed = act.to_call;
    // Where the least raise is all there is, the all-in button says it.
    const range = act.min_raise_to !== null && act.max_raise_to > act.min_raise_to;
    return {
      check: owed === 0,
      call: owed > 0 && owed < seat.stack ? owed : null,
      raise: range ? { kind: pub.bet > 0 ? "raise" : "bet", min: act.min_raise_to, max: act.max_raise_to } : null,
      allIn: act.can_all_in ? seat.stack : null,
    };
  }

  /** The quick amounts of a bet or raise, as `to`: a raise of the pot counts the call first. */
  function sizes(pub) {
    const { to_call: owed, min_raise_to: min, max_raise_to: max } = pub.to_act;
    const of = (share) => clamp(pub.bet + Math.floor((pub.pot + owed) * share), min, max);
    return { min, half: of(0.5), pot: of(1), max };
  }

  // Who did what from one view to the next, as player -> "fold" | "check" | "call" | "bet" | "raise" |
  // "all_in". Views may be skipped, so only what can be told for sure is in it.
  function moves(prev, next) {
    const found = new Map();
    if (!prev || prev.hand !== next.hand || prev.state === "over") return found;
    const before = new Map(prev.seats.map((s) => [s.player, s]));
    const sameStreet = prev.state === next.state;
    // Exactly one turn was taken: the one that was up.
    const one = Boolean(prev.to_act) &&
      (next.state === "over" ? next.turn === prev.turn : next.turn === prev.turn + 1);
    const raised = next.seats.filter((s) => sameStreet && s.bet > prev.bet && s.bet > (before.get(s.player)?.bet ?? 0));
    for (const seat of next.seats) {
      const old = before.get(seat.player);
      if (!old || seat.state === "left") continue;
      if (seat.state === "folded" && old.state !== "folded") found.set(seat.player, "fold");
      else if (seat.state === "all_in" && old.state !== "all_in") found.set(seat.player, "all_in");
      else if (sameStreet && seat.bet > old.bet) {
        if (seat.bet <= prev.bet) found.set(seat.player, "call");
        // With views skipped and several above the old bet, the one who raised is not known.
        else if (one || raised.length === 1) found.set(seat.player, prev.bet > 0 ? "raise" : "bet");
      }
    }
    if (one) {
      const actor = prev.to_act.player;
      const seat = next.seats.find((s) => s.player === actor);
      const old = before.get(actor);
      if (seat && old && !found.has(actor) && seat.state !== "left" && seat.state !== "folded") {
        if (prev.to_act.to_call === 0 && (!sameStreet || seat.bet === old.bet)) found.set(actor, "check");
        else if (prev.to_act.to_call > 0 && !sameStreet) found.set(actor, "call");
      }
    }
    return found;
  }

  /** The chips that left the front of the seats for the middle between two views of a hand. */
  function collected(prev, next, moved) {
    if (!prev || prev.hand !== next.hand) return [];
    const ended = next.state === "over" && prev.state !== "over";
    if (!ended && next.board.length <= prev.board.length) return [];
    return prev.seats.flatMap((s) => {
      // The call that closed the street was never seen lying there.
      const called = moved.get(s.player) === "call" && prev.to_act?.player === s.player ? prev.to_act.to_call : 0;
      const amount = s.bet + called;
      return amount > 0 ? [{ player: s.player, amount }] : [];
    });
  }

  /** Who wins how much over all pots, the main pot's winners first. */
  function winnings(result) {
    const total = new Map();
    for (const pot of result.pots) {
      for (const { player, amount } of pot.winners) total.set(player, (total.get(player) || 0) + amount);
    }
    return Array.from(total, ([player, amount]) => ({ player, amount }));
  }

  /** The hand that took the main pot, which is the best of all, and its five cards. */
  function best(result) {
    const winners = new Set((result.pots[0]?.winners || []).map((w) => w.player));
    const hands = result.shown.filter((s) => winners.has(s.player));
    return { hand: hands[0] ?? null, cards: new Set(hands.flatMap((s) => s.best)) };
  }

  // A hand in words: the message and the ranks in it. `best` is in the order in which the cards
  // count, so the pair or the highest card comes first.
  function words(category, cards) {
    const one = (i) => ({ rank: cards[i]?.[0], many: false });
    const many = (i) => ({ rank: cards[i]?.[0], many: true });
    switch (category) {
      case "high_card": return { key: "hand.high_card", a: one(0) };
      case "pair": return { key: "hand.pair", a: many(0) };
      case "two_pair": return { key: "hand.two_pair", a: many(0), b: many(2) };
      case "three_of_a_kind": return { key: "hand.three_of_a_kind", a: many(0) };
      case "straight": return { key: "hand.straight", a: one(0) };
      case "flush": return { key: "hand.flush", a: one(0) };
      case "full_house": return { key: "hand.full_house", a: many(0), b: many(3) };
      case "four_of_a_kind": return { key: "hand.four_of_a_kind", a: many(0) };
      case "straight_flush":
        return cards[0]?.[0] === "A" ? { key: "hand.royal_flush" } : { key: "hand.straight_flush", a: one(0) };
      default: return null;
    }
  }

  /** A name short enough for a line of its own in the middle of the table. */
  function short(name, most = 16) {
    const letters = Array.from(String(name));
    return letters.length <= most ? String(name) : letters.slice(0, most - 1).join("").trimEnd() + "…";
  }

  return Object.freeze({ options, offer, sizes, moves, collected, winnings, best, words, short });
})();

(() => {
  I18n.add("poker", /*messages*/{
    "blurb": ["Texas Hold'em, no limit", "Texas Hold'em ohne Limit"],
    "option.stack": ["Stack", "Startchips"],
    "option.small": ["Small blind", "Small Blind"],
    "option.big": ["Big blind", "Big Blind"],
    "option.seconds": ["Seconds per move", "Sekunden pro Zug"],
    "summary": ["{stack} chips · Blinds {small}/{big} · {seconds} s per move",
      "{stack} Chips · Blinds {small}/{big} · {seconds} s pro Zug"],

    "board": ["Board", "Board"],
    "hand.yours": ["Your cards", "Deine Karten"],
    "pot": ["Pot {amount}", "Pot {amount}"],
    "pot.main": ["Main pot {amount}", "Main Pot {amount}"],
    "pot.side": ["Side pot {amount}", "Side Pot {amount}"],
    "pot.side_n": ["Side pot {number}: {amount}", "Side Pot {number}: {amount}"],
    "pot.short.main": ["Main {amount}", "Main {amount}"],
    "pot.short.side": ["Side {amount}", "Side {amount}"],
    "pot.players": ["Played for by {names}", "Darum spielen {names}"],

    "blind.small": ["SB", "SB"],
    "blind.big": ["BB", "BB"],
    "blind.small.long": ["Small blind", "Small Blind"],
    "blind.big.long": ["Big blind", "Big Blind"],

    "state.folded": ["Folded", "Gefoldet"],
    "state.all_in": ["All-in", "All-in"],
    "state.waiting": ["Waiting", "Wartet"],
    "state.out": ["Out", "Raus"],
    "state.left": ["Left", "Weg"],

    "move.fold": ["Fold", "Fold"],
    "move.check": ["Check", "Check"],
    "move.call": ["Call", "Call"],
    "move.bet": ["Bet", "Bet"],
    "move.raise": ["Raise", "Raise"],
    "move.all_in": ["All-in", "All-in"],

    "act.fold": ["Fold", "Fold"],
    "act.check": ["Check", "Check"],
    "act.call": ["Call", "Call"],
    "act.bet": ["Bet", "Bet"],
    "act.raise": ["Raise to", "Raise auf"],
    "act.all_in": ["All-in", "All-in"],
    "act.rebuy": ["Rebuy", "Rebuy"],
    "preset.min": ["Min", "Min"],
    "preset.half": ["½ Pot", "½ Pot"],
    "preset.pot": ["Pot", "Pot"],
    "preset.all_in": ["All-in", "All-in"],

    "note.watching": ["You're watching, so you get no cards.", "Du schaust zu und bekommst keine Karten."],
    "note.waiting": ["You get cards from the next hand.", "Ab der nächsten Hand bekommst du Karten."],
    "note.out": ["You're out of chips. Rebuy to get cards again.", "Keine Chips mehr. Nach einem Rebuy bekommst du wieder Karten."],
    "note.folded": ["You folded.", "Du hast gefoldet."],
    "note.all_in": ["You're all-in.", "Du bist All-in."],
    "note.other": ["{name} to act", "{name} ist dran"],
    "note.next": ["Next hand", "Nächste Hand"],
    "note.nobody": ["Waiting for a second player with chips", "Es fehlt ein zweiter Spieler mit Chips"],

    "result.you": ["You win {amount}", "Du gewinnst {amount}"],
    "result.one": ["{name} wins {amount}", "{name} gewinnt {amount}"],
    "result.split": ["Split pot: {names}", "Split Pot: {names}"],
    "result.main": ["Main pot: {names}", "Main Pot: {names}"],
    "result.folds": ["Everyone else folded", "Alle anderen haben gefoldet"],
    "and": ["{a} and {b}", "{a} und {b}"],

    "category.high_card": ["High card", "High Card"],
    "category.pair": ["Pair", "Paar"],
    "category.two_pair": ["Two pair", "Zwei Paare"],
    "category.three_of_a_kind": ["Trips", "Drilling"],
    "category.straight": ["Straight", "Straße"],
    "category.flush": ["Flush", "Flush"],
    "category.full_house": ["Full house", "Full House"],
    "category.four_of_a_kind": ["Quads", "Vierling"],
    "category.straight_flush": ["Straight flush", "Straight Flush"],

    "hand.high_card": ["High card, {a}", "High Card {a}"],
    "hand.pair": ["Pair of {a}", "Paar {a}"],
    "hand.two_pair": ["Two pair, {a} and {b}", "Zwei Paare, {a} und {b}"],
    "hand.three_of_a_kind": ["Three of a kind, {a}", "Drilling {a}"],
    "hand.straight": ["Straight, {a} high", "Straße bis {a}"],
    "hand.flush": ["Flush, {a} high", "Flush, {a} hoch"],
    "hand.full_house": ["Full house, {a} and {b}", "Full House, {a} und {b}"],
    "hand.four_of_a_kind": ["Four of a kind, {a}", "Vierling {a}"],
    "hand.straight_flush": ["Straight flush, {a} high", "Straight Flush bis {a}"],
    "hand.royal_flush": ["Royal flush", "Royal Flush"],

    "one.A": ["ace", "Ass"],
    "one.K": ["king", "König"],
    "one.Q": ["queen", "Dame"],
    "one.J": ["jack", "Bube"],
    "one.T": ["ten", "Zehn"],
    "one.9": ["nine", "Neun"],
    "one.8": ["eight", "Acht"],
    "one.7": ["seven", "Sieben"],
    "one.6": ["six", "Sechs"],
    "one.5": ["five", "Fünf"],
    "one.4": ["four", "Vier"],
    "one.3": ["three", "Drei"],
    "one.2": ["two", "Zwei"],
    "many.A": ["aces", "Asse"],
    "many.K": ["kings", "Könige"],
    "many.Q": ["queens", "Damen"],
    "many.J": ["jacks", "Buben"],
    "many.T": ["tens", "Zehnen"],
    "many.9": ["nines", "Neunen"],
    "many.8": ["eights", "Achten"],
    "many.7": ["sevens", "Siebenen"],
    "many.6": ["sixes", "Sechsen"],
    "many.5": ["fives", "Fünfen"],
    "many.4": ["fours", "Vieren"],
    "many.3": ["threes", "Dreien"],
    "many.2": ["twos", "Zweien"]
  }/*end messages*/);

  /** As PAUSE_MS in ../poker/table.rs. */
  const PAUSE_MS = 7000;
  /** Between two cards of the board turning over. */
  const REVEAL_MS = 280;

  function mount(root, ctx) {
    const table = Table.create(root, { layout: "ring" });
    const t = ctx.t;

    // The middle: the board on its five places, the pot, and at the end who won.
    const board = UI.h("div", { class: "poker-board", role: "group", "aria-label": t("board") });
    const slots = UI.h("div", { class: "poker-slots", "aria-hidden": "true" },
      Array.from({ length: 5 }, () => UI.h("span")));
    const potChips = Chips.stack(0, { label: false });
    const potText = UI.h("span", { class: "poker-pot-total" });
    const sidePots = UI.h("span", { class: "poker-sidepots" });
    const pot = UI.h("div", { class: "poker-pot" }, potChips, potText, sidePots);
    const headline = UI.h("p", { class: "poker-winner" });
    const reason = UI.h("p", { class: "poker-reason" });
    const result = UI.h("div", { class: "poker-result", role: "status", hidden: true }, headline, reason);
    table.center.append(UI.h("div", { class: "poker-middle" }, slots, board), pot, result);

    // The dock: a line to this player, the amount or the pots that were paid, the moves.
    const ring = Countdown.ring();
    const noteText = UI.h("span");
    table.note.append(ring, noteText);
    const payout = UI.h("ul", { class: "poker-payout" });
    table.hand.setAttribute("role", "group");
    table.hand.setAttribute("aria-label", t("hand.yours"));

    let view = null; // [pub, priv, state] of the last update
    let notes = new Map(); // player -> their last move
    let hand = null; // the hand on the table
    let revealed = 0; // cards of the board that are face up
    let timer = 0;
    let paid = null; // the hand whose winnings were moved
    let amount = null;
    let amountTurn = "";
    let updating = false;

    const send = (move, to) => {
      const [pub, , state] = view;
      if (state.busy || !PokerRules.offer(pub, state.me)) return;
      ctx.send(to === undefined ? { do: move, turn: pub.turn } : { do: move, turn: pub.turn, to });
    };

    function list(names) {
      if (names.length < 2) return names.join("");
      return t("and", { a: names.slice(0, -1).join(", "), b: names.at(-1) });
    }

    const name = (player) => PokerRules.short(ctx.name(player));
    const rank = (part) => (part ? t((part.many ? "many." : "one.") + part.rank) : "");

    function handName(shown) {
      const words = PokerRules.words(shown.category, shown.best);
      return words ? t(words.key, { a: rank(words.a), b: rank(words.b) }) : "";
    }

    function potName(index, count, chips) {
      const amountText = ctx.chips(chips);
      if (index === 0) return t("pot.main", { amount: amountText });
      if (count <= 2) return t("pot.side", { amount: amountText });
      return t("pot.side_n", { number: index, amount: amountText });
    }

    // --- the seats ------------------------------------------------------------------------------

    function badge(seat) {
      let element = seat.plate.querySelector(".poker-blind");
      if (!element) {
        element = UI.h("span", { class: "poker-blind", role: "img", hidden: true });
        seat.plate.append(element);
      }
      return element;
    }

    function showChips(seat, chips, won) {
      let stack = seat.bet.firstElementChild;
      if (!chips) {
        stack?.remove();
        return null;
      }
      if (!stack) {
        stack = Chips.stack(chips);
        seat.bet.append(stack);
      }
      Chips.set(stack, chips);
      UI.text(stack.querySelector(".stack-label"), (won ? "+" : "") + ctx.chips(chips));
      stack.classList.toggle("poker-won", won);
      return stack;
    }

    function drawSeats(pub, state, outcome) {
      const over = pub.state === "over";
      const total = (pub.options?.move_seconds || 0) * 1000;
      const up = state.closed ? null : pub.to_act;
      const shown = new Map((outcome?.result.shown || []).map((s) => [s.player, s]));
      const seats = table.seats(pub.seats.map((s) => {
        const turn = up?.player === s.player;
        const shows = shown.get(s.player);
        const move = shows ? null : notes.get(s.player);
        let word = "";
        if (shows) word = t("category." + shows.category);
        else if (move) word = t("move." + move);
        else if (s.state !== "playing") word = t("state." + s.state);
        return {
          id: s.player,
          name: ctx.name(s.player),
          me: s.player === state.me,
          stack: shows || s.state === "all_in" || s.state === "out" || s.state === "left" ? null : s.stack,
          state: word,
          dealer: s.player === pub.button,
          turn,
          deadline: turn ? up.deadline : null,
          total,
          dim: s.state === "folded" || s.state === "out" || s.state === "left" || s.state === "waiting",
        };
      }));
      for (const s of pub.seats) {
        const seat = seats.get(s.player);
        const shows = shown.get(s.player);
        seat.element.dataset.state = s.state;
        seat.element.classList.toggle("is-shown", Boolean(shows));
        seat.element.classList.toggle("is-winner", Boolean(outcome?.won.has(s.player)));
        const move = notes.get(s.player);
        seat.plate.querySelector(".seat-state").classList.toggle("is-move", Boolean(move) && !shows);

        const blind = badge(seat);
        const which = s.player === pub.small_blind ? "small" : s.player === pub.big_blind ? "big" : null;
        UI.attr(blind, "hidden", !which);
        if (which) {
          UI.text(blind, t("blind." + which));
          UI.attr(blind, "aria-label", t("blind." + which + ".long"));
          UI.attr(blind, "title", t("blind." + which + ".long"));
        }

        // One's own cards are large in the dock.
        let codes = [];
        if (s.player !== state.me) {
          if (shows) codes = shows.cards;
          else if (s.has_cards && !(outcome && outcome.result.shown.length)) codes = [null, null];
        }
        Cards.row(seat.cards, codes, {
          from: table.area,
          animate: !state.initial,
          highlight: (code) => Boolean(shows && outcome.cards.has(code)),
          dim: (code) => Boolean(shows && code && !outcome.cards.has(code)),
        });

        const won = outcome?.won.get(s.player);
        const before = Number(seat.bet.firstElementChild?.dataset.amount || 0);
        const chips = showChips(seat, won || (over ? 0 : s.bet), Boolean(won));
        // A new bet comes from the player.
        if (chips && !won && s.bet > before && !state.initial) Anim.from(chips, seat.plate);
      }
      return seats;
    }

    // --- the middle -----------------------------------------------------------------------------

    function drawMiddle(pub, state, outcome) {
      const codes = pub.board.map((code, i) => (i < revealed ? code : null));
      Cards.row(board, codes, {
        from: table.area,
        animate: !state.initial,
        highlight: (code) => Boolean(outcome && code && outcome.cards.has(code)),
        dim: (code) => Boolean(outcome && outcome.cards.size && code && !outcome.cards.has(code)),
      });

      // While the board is still turning over at the end, the pot stays where it was.
      const paidOut = pub.state === "over" && pub.result
        ? pub.result.pots.reduce((sum, p) => sum + p.amount, 0) : 0;
      const collectedChips = pub.pots.reduce((sum, p) => sum + p.amount, 0) || paidOut;
      const whole = pub.pot || paidOut;
      pot.hidden = Boolean(outcome) || !whole;
      Chips.set(potChips, collectedChips);
      UI.text(potText, t("pot", { amount: ctx.chips(whole) }));
      UI.keyed(sidePots, pub.pots.length > 1 ? pub.pots.map((p, i) => ({ ...p, i })) : [], {
        key: (p) => p.i,
        create: () => UI.h("span"),
        update: (element, p) => {
          UI.text(element, t(p.i ? "pot.short.side" : "pot.short.main", { amount: ctx.chips(p.amount) }));
          UI.attr(element, "title", potName(p.i, pub.pots.length, p.amount) + " · " +
            t("pot.players", { names: list(p.players.map(ctx.name)) }));
        },
      });

      result.hidden = !outcome;
      if (!outcome) return;
      const winners = PokerRules.winnings(outcome.result);
      let line;
      if (winners.length === 1) {
        const [{ player, amount: chips }] = winners;
        line = t(player === state.me ? "result.you" : "result.one",
          { name: name(player), amount: ctx.chips(chips) });
      } else if (outcome.result.pots.length === 1) {
        line = t("result.split", { names: list(winners.map((w) => name(w.player))) });
      } else if (winners.length > 2) {
        // Who got what is listed pot by pot below and at the seats.
        line = t("result.main", { names: list(outcome.result.pots[0].winners.map((w) => name(w.player))) });
      } else {
        line = winners.map((w) => `${name(w.player)} +${ctx.chips(w.amount)}`).join(" · ");
      }
      UI.text(headline, line);
      UI.text(reason, outcome.hand ? handName(outcome.hand) : t("result.folds"));
    }

    // --- the dock -------------------------------------------------------------------------------

    function drawHand(pub, priv, state, outcome) {
      const seat = pub.seats.find((s) => s.player === state.me);
      let codes = [];
      if (seat) {
        if (priv && priv.hand === pub.hand && Array.isArray(priv.cards)) codes = priv.cards;
        else if (seat.has_cards) codes = [null, null];
      }
      const folded = seat?.state === "folded";
      const shows = Boolean(outcome?.result.shown.some((s) => s.player === state.me));
      Cards.row(table.hand, codes, {
        from: table.area,
        animate: !state.initial,
        highlight: (code) => Boolean(shows && outcome.cards.has(code)),
        dim: (code) => folded || Boolean(shows && code && !outcome.cards.has(code)),
      });
    }

    function drawPayout(state, outcome) {
      const pots = outcome?.result.pots || [];
      // One winner of one pot is all said above the board.
      const wanted = pots.length > 1 || pots[0]?.winners.length > 1;
      UI.keyed(payout, wanted ? pots.map((p, i) => ({ ...p, i })) : [], {
        key: (p) => p.i,
        create: () => UI.h("li", {}, UI.h("span"), UI.h("b")),
        update: (element, p) => {
          const who = (player) => PokerRules.short(ctx.name(player), 12);
          UI.text(element.firstElementChild, t(p.i ? "pot.short.side" : "pot.short.main",
            { amount: ctx.chips(p.amount) }));
          UI.text(element.lastElementChild, p.winners.length === 1
            ? who(p.winners[0].player)
            : p.winners.map((w) => `${who(w.player)} +${ctx.chips(w.amount)}`).join(", "));
          UI.attr(element, "title", potName(p.i, pots.length, p.amount));
        },
      });
      if (wanted && !payout.isConnected) table.amount.append(payout);
      if (!wanted) payout.remove();
    }

    function drawNote(pub, state) {
      const seat = pub.seats.find((s) => s.player === state.me);
      const over = pub.state === "over";
      let text = "";
      if (state.closed) text = "";
      // Between hands the header already says who is only watching; the line tells when it goes on.
      else if (!seat && state.me === null) text = over && pub.next_hand_at ? t("note.next") : t("note.watching");
      else if (!seat) text = t("note.waiting");
      else if (seat.state === "waiting") text = t("note.waiting");
      else if (seat.state === "out") text = t("note.out");
      else if (over) text = pub.next_hand_at ? t("note.next") : t("note.nobody");
      else if (seat.state === "folded") text = t("note.folded");
      else if (seat.state === "all_in") text = t("note.all_in");
      else if (pub.to_act?.player === state.me) text = t("turn");
      else if (pub.to_act) text = t("note.other", { name: name(pub.to_act.player) });
      UI.text(noteText, text);
      const next = over && !state.closed ? pub.next_hand_at : null;
      Countdown.set(ring, next, PAUSE_MS);
      table.note.hidden = !text && !next;
    }

    function drawActions(pub, state) {
      const offer = state.closed ? null : PokerRules.offer(pub, state.me);
      const seat = pub.seats.find((s) => s.player === state.me);
      ctx.turn(Boolean(offer));
      const actions = [];
      const button = (id, key, tone, press, detail) => actions.push({
        id, key, tone, label: t("act." + id), detail, disabled: state.busy, press,
      });

      const raise = offer?.raise;
      if (raise) {
        const sizes = PokerRules.sizes(pub);
        const presets = [["min", sizes.min], ["half", sizes.half], ["pot", sizes.pot], ["all_in", sizes.max]]
          .map(([id, value]) => ({ id, value, label: t("preset." + id) }));
        const shape = { min: raise.min, max: raise.max, step: pub.options?.big_blind || 1, presets };
        const turn = `${pub.hand}:${pub.turn}`;
        amount ??= Amount.create({
          ...shape,
          onChange: () => { if (!updating) draw(); },
          onSubmit: (value) => {
            const now = PokerRules.offer(view[0], view[2].me)?.raise;
            if (now) send(now.kind, value);
          },
        });
        updating = true;
        // A new turn starts at the least raise; within one, what was chosen stays.
        amount.update(turn === amountTurn ? shape : { ...shape, value: raise.min });
        amountTurn = turn;
        updating = false;
        if (!amount.element.isConnected) table.amount.append(amount.element);
      } else amount?.element.remove();

      if (offer) {
        // Folding where checking is free is rarely meant.
        button("fold", "f", offer.check ? "quiet" : "plain", () => send("fold"));
        if (offer.check) button("check", "c", "turn", () => send("check"));
        if (offer.call !== null) button("call", "c", "turn", () => send("call"), ctx.chips(offer.call));
        if (raise) {
          const to = amount.value();
          actions.push({
            id: "raise", key: "r", tone: "plain", label: t("act." + raise.kind), detail: ctx.chips(to),
            disabled: state.busy, press: () => send(raise.kind, amount.value()),
          });
        }
        // Where all-in is the only way on, it is the move that is up.
        if (offer.allIn !== null) {
          button("all_in", "a", !offer.check && offer.call === null ? "turn" : "plain",
            () => send("all_in"), ctx.chips(offer.allIn));
        }
      }
      if (!state.closed && seat?.can_rebuy) {
        button("rebuy", "b", "primary", () => { if (!view[2].busy) ctx.send({ do: "rebuy" }); },
          ctx.chips(pub.options?.stack || 0));
      }
      Actions.update(table.actions, actions);
    }

    // --- all of it ------------------------------------------------------------------------------

    function draw() {
      const [pub, priv, state] = view;
      // The end is told once the last card of the board lies open.
      const settled = pub.state === "over" && pub.result && revealed >= pub.board.length;
      let outcome = null;
      if (settled) {
        const best = PokerRules.best(pub.result);
        outcome = {
          result: pub.result,
          hand: best.hand,
          cards: best.cards,
          won: new Map(PokerRules.winnings(pub.result).map((w) => [w.player, w.amount])),
        };
      }
      root.classList.toggle("is-over", Boolean(outcome));
      drawMiddle(pub, state, outcome);
      const seats = drawSeats(pub, state, outcome);
      drawHand(pub, priv, state, outcome);
      drawPayout(state, outcome);
      drawNote(pub, state);
      drawActions(pub, state);
      table.relayout();
      if (outcome && paid !== pub.hand) {
        paid = pub.hand;
        if (!state.initial) {
          for (const player of outcome.won.keys()) {
            const chips = seats.get(player)?.bet.firstElementChild;
            if (chips) Anim.from(chips, board, { duration: 450 });
          }
        }
      }
    }

    function reveal() {
      timer = 0;
      revealed++;
      draw();
      schedule();
    }

    function schedule() {
      if (!timer && revealed < view[0].board.length) timer = setTimeout(reveal, REVEAL_MS);
    }

    return {
      update(pub, priv, state) {
        if (!pub || !Array.isArray(pub.seats)) return;
        const prev = view?.[0] ?? null;
        view = [pub, priv, state];
        const moved = PokerRules.moves(prev, pub);
        if (hand !== pub.hand) {
          hand = pub.hand;
          notes = new Map();
          revealed = 0;
          amountTurn = "";
          clearTimeout(timer);
          timer = 0;
          // Dealt anew.
          table.hand.replaceChildren();
          for (const cards of root.querySelectorAll(".seat-cards")) cards.replaceChildren();
        }
        // After a skipped view it may not be known who did what: better no word than an old one.
        if (moved.size || prev?.turn !== pub.turn || prev?.state !== pub.state) notes = moved;
        if (pub.to_act) notes.delete(pub.to_act.player);
        revealed = state.initial || state.closed || Anim.reduced()
          ? pub.board.length : Math.min(revealed, pub.board.length);

        // Read where the bets lie before they are gone.
        const flights = state.initial ? [] : PokerRules.collected(prev, pub, moved).flatMap((c) => {
          const seat = root.querySelector(`.seat[data-seat="${Number(c.player)}"]`);
          const from = seat?.querySelector(".seat-bet .stack") ?? seat?.querySelector(".seat-plate");
          return from ? [{ from: from.getBoundingClientRect(), amount: c.amount }] : [];
        });
        draw();
        const to = pot.hidden ? table.center : potChips.hidden ? potText : potChips;
        for (const flight of flights) Chips.fly(flight.from, to, flight.amount);
        schedule();
      },
      unmount() {
        clearTimeout(timer);
      },
    };
  }

  Games.register("poker", {
    emblem: () => UI.h("span", { class: "emblem-cards" }, Cards.french("As"), Cards.french("Kh")),
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 10, max: 1000000, step: 100 },
      { key: "small_blind", type: "number", label: "option.small", default: 5, min: 1, max: 500000 },
      { key: "big_blind", type: "number", label: "option.big", default: 10, min: 1, max: 500000 },
      { key: "move_seconds", type: "choice", label: "option.seconds", default: 30,
        choices: [{ value: 15, text: "15" }, { value: 30, text: "30" }, { value: 60, text: "60" }] },
    ],
    wire: PokerRules.options,
    summary(options, ctx) {
      const { stack, small_blind: small, big_blind: big, move_seconds: seconds } = options;
      if (![stack, small, big, seconds].every((n) => typeof n === "number")) return "";
      return ctx.t("summary", { stack: ctx.chips(stack), small: ctx.chips(small), big: ctx.chips(big),
        seconds: ctx.chips(seconds) });
    },
    mount,
  });
})();
