"use strict";
// Roulette (#834): the wheel and the betting layout. The options, actions and views are in the
// module docs of ../roulette.rs.

// What the page works out without a DOM (checked by dev.html#check).
const RouletteRules = (() => {
  /** The pockets of the European wheel, clockwise from zero. */
  const WHEEL = [0, 32, 15, 19, 4, 21, 2, 25, 17, 34, 6, 27, 13, 36, 11, 30, 8, 23, 10, 5, 24, 16, 33, 1, 20, 14,
    31, 9, 22, 18, 29, 7, 28, 12, 35, 3, 26];
  const RED = new Set([1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36]);
  const color = (n) => (n === 0 ? "green" : RED.has(n) ? "red" : "black");
  const PAYS = { straight: 35, split: 17, street: 11, corner: 8, line: 5, dozen1: 2, dozen2: 2, dozen3: 2,
    column1: 2, column2: 2, column3: 2, red: 1, black: 1, even: 1, odd: 1, low: 1, high: 1 };
  const OUTSIDE = {
    dozen1: (n) => n <= 12, dozen2: (n) => n > 12 && n <= 24, dozen3: (n) => n > 24,
    column1: (n) => n % 3 === 1, column2: (n) => n % 3 === 2, column3: (n) => n % 3 === 0,
    red: (n) => RED.has(n), black: (n) => !RED.has(n), even: (n) => n % 2 === 0, odd: (n) => n % 2 === 1,
    low: (n) => n <= 18, high: (n) => n > 18,
  };
  /** The layout is 14 columns wide and this many rows of a number high. */
  const HEIGHT = 5.22;
  const MAX_SPOTS = 20;
  const SPIN_MS = 6000;
  const PAUSE_MS = 6000;

  const keyOf = (kind, numbers) => `${kind}:${[...numbers].sort((a, b) => a - b).join("-")}`;
  const numbersOf = (kind, numbers) => (OUTSIDE[kind]
    ? Array.from({ length: 36 }, (_, i) => i + 1).filter(OUTSIDE[kind])
    : numbers);

  /**
   * Every place a chip can lie on. `cx`, `cy` is its middle and `w`, `h` its size, in columns
   * and rows of the layout; `big` marks the fields, the others lie on their edges.
   */
  function spots() {
    const found = [];
    const add = (kind, numbers, cx, cy, w, h, big = false) => found.push(
      { key: keyOf(kind, numbers), kind, numbers, covers: numbersOf(kind, numbers), cx, cy, w, h, big });
    // Zero stands left; a street is a column, its lowest number at the bottom.
    const column = (n) => 1 + Math.floor((n - 1) / 3);
    const row = (n) => 2 - ((n - 1) % 3);
    add("straight", [0], 0.5, 1.5, 1, 3, true);
    for (let n = 1; n <= 36; n++) add("straight", [n], column(n) + 0.5, row(n) + 0.5, 1, 1, true);
    for (let n = 1; n <= 3; n++) add("split", [0, n], 1, row(n) + 0.5, 0.36, 0.6);
    for (let n = 1; n <= 36; n++) {
      if (n % 3 !== 0) add("split", [n, n + 1], column(n) + 0.5, row(n), 0.6, 0.36);
      if (n <= 33) add("split", [n, n + 3], column(n) + 1, row(n) + 0.5, 0.36, 0.6);
      if (n % 3 !== 0 && n <= 32) add("corner", [n, n + 1, n + 3, n + 4], column(n) + 1, row(n), 0.42, 0.42);
    }
    add("street", [0, 1, 2], 1, 2, 0.42, 0.42);
    add("street", [0, 2, 3], 1, 1, 0.42, 0.42);
    add("corner", [0, 1, 2, 3], 1, 3, 0.42, 0.4);
    for (let n = 1; n <= 34; n += 3) add("street", [n, n + 1, n + 2], column(n) + 0.5, 3, 0.6, 0.36);
    for (let n = 1; n <= 31; n += 3) {
      add("line", [n, n + 1, n + 2, n + 3, n + 4, n + 5], column(n) + 1, 3, 0.42, 0.36);
    }
    [3, 2, 1].forEach((n, i) => add("column" + n, [], 13.5, i + 0.5, 1, 1, true));
    [1, 2, 3].forEach((n, i) => add("dozen" + n, [], 3 + 4 * i, 3.72, 4, 1, true));
    ["low", "even", "red", "black", "odd", "high"].forEach((kind, i) => add(kind, [], 2 + 2 * i, 4.72, 2, 1, true));
    return found;
  }

  /** Where an arrow key leads from a spot: the nearest one that way, or null. */
  function neighbor(all, from, dx, dy) {
    let best = null;
    let bestScore = [Infinity, Infinity];
    for (const spot of all) {
      const ahead = dx ? (spot.cx - from.cx) * dx : (spot.cy - from.cy) * dy;
      if (ahead < 0.01) continue;
      const off = Math.abs(dx ? spot.cy - from.cy : spot.cx - from.cx);
      // A field is as good as straight ahead as long as its side reaches there.
      const half = (s) => (s.big ? (dx ? s.h : s.w) / 2 : 0);
      const score = [ahead + 2.5 * Math.max(0, off - Math.max(half(spot), half(from))), off];
      if (score[0] < bestScore[0] - 1e-6 || (score[0] < bestScore[0] + 1e-6 && score[1] < bestScore[1])) {
        best = spot;
        bestScore = score;
      }
    }
    return best;
  }

  const clamp = (value, min, max) => Math.min(Math.max(value, min), max);
  const whole = (value, fallback) => (Number.isFinite(Number(value)) && Number(value) > 0
    ? Math.trunc(Number(value)) : fallback);

  /** The table's options from the form: always ones the rules take, so Start is never refused. */
  function options(values) {
    const stack = clamp(whole(values.stack, 1000), 10, 1000000);
    const least = clamp(whole(values.min_chip, 5), 1, stack);
    const most = clamp(whole(values.max_bet, 1000), least, 1000000);
    const seconds = clamp(whole(values.bet_seconds, 30), 5, 600);
    return { stack, min_chip: least, max_bet: most, bet_seconds: seconds };
  }

  /** The chips to choose from: the smallest allowed one and the usual ones above it. */
  function chips(min, max) {
    return [min, ...Chips.VALUES.filter((v) => v > min && v <= max)].slice(0, 5);
  }

  /** The bets of a seat by spot. */
  const bets = (seat) => new Map((seat?.bets || []).map(([kind, numbers, amount]) =>
    [keyOf(kind, numbers), { kind, numbers, amount }]));

  /**
   * Where the wheel and the ball are when `share` (0..1) of the spin has passed, as angles in
   * degrees clockwise from the top, and how far out the ball is (1 in the track, 0 in the
   * pocket). At 1 the wheel stands with zero at the top and the ball lies on `number`.
   */
  function pose(share, number, round) {
    const p = clamp(share, 0, 1);
    const left = (1 - p) ** 3;
    const pocket = (WHEEL.indexOf(number) * 360) / WHEEL.length;
    const start = 6 * 360 + ((Math.trunc(round) * 137) % 360);
    const wheel = -720 * left;
    const fall = clamp((p - 0.55) / 0.35, 0, 1);
    return { wheel, ball: wheel + pocket + start * left, out: 1 - fall * fall * (3 - 2 * fall) };
  }

  return Object.freeze({
    WHEEL, HEIGHT, MAX_SPOTS, SPIN_MS, PAUSE_MS, PAYS,
    color, keyOf, spots, neighbor, options, chips, bets, pose,
  });
})();

(() => {
  I18n.add("roulette", /*messages*/{
    "blurb": ["European wheel, one zero", "Europäisch, mit einer Null"],
    "option.stack": ["Stack", "Startchips"],
    "option.min_chip": ["Smallest chip", "Kleinster Chip"],
    "option.max_bet": ["Most per spin", "Höchstens pro Runde"],
    "option.bet_seconds": ["Seconds to bet", "Sekunden zum Setzen"],
    "summary": ["Stack {stack} · chips from {min} · up to {max} a spin · {seconds} s to bet",
      "Startchips {stack} · ab {min} · höchstens {max} pro Runde · {seconds} s zum Setzen"],

    "phase.betting": ["Place bets", "Setzen"],
    "phase.spinning": ["No more bets", "Nichts geht mehr"],
    "phase.result": ["Next round", "Nächste Runde"],

    "color.green": ["Zero", "Null"],
    "color.red": ["Red", "Rot"],
    "color.black": ["Black", "Schwarz"],

    "field.red": ["Red", "Rot"],
    "field.black": ["Black", "Schwarz"],
    "field.even": ["Even", "Gerade"],
    "field.odd": ["Odd", "Ungerade"],
    "field.low": ["1–18", "1–18"],
    "field.high": ["19–36", "19–36"],
    "field.dozen1": ["1st dozen", "1. Dutzend"],
    "field.dozen2": ["2nd dozen", "2. Dutzend"],
    "field.dozen3": ["3rd dozen", "3. Dutzend"],

    "spot.straight": ["Number {numbers}", "Zahl {numbers} (Plein)"],
    "spot.split": ["Split {numbers}", "Zwei Zahlen {numbers} (Cheval)"],
    "spot.street": ["Street {numbers}", "Querreihe {numbers}"],
    "spot.trio": ["Trio {numbers}", "Trio {numbers}"],
    "spot.corner": ["Corner {numbers}", "Vier Zahlen {numbers} (Carré)"],
    "spot.four": ["First four {numbers}", "Die ersten Vier {numbers}"],
    "spot.line": ["Line {numbers}", "Zwei Querreihen {numbers}"],
    "spot.dozen1": ["1st dozen, 1–12", "1. Dutzend, 1–12"],
    "spot.dozen2": ["2nd dozen, 13–24", "2. Dutzend, 13–24"],
    "spot.dozen3": ["3rd dozen, 25–36", "3. Dutzend, 25–36"],
    "spot.column1": ["1st column, 1 to 34", "1. Kolonne, 1 bis 34"],
    "spot.column2": ["2nd column, 2 to 35", "2. Kolonne, 2 bis 35"],
    "spot.column3": ["3rd column, 3 to 36", "3. Kolonne, 3 bis 36"],
    "spot.red": ["Red", "Rot"],
    "spot.black": ["Black", "Schwarz"],
    "spot.even": ["Even", "Gerade"],
    "spot.odd": ["Odd", "Ungerade"],
    "spot.low": ["Low, 1–18", "1–18"],
    "spot.high": ["High, 19–36", "19–36"],
    "pays": ["pays {n}:1", "zahlt {n}:1"],
    "there": ["{name} {amount}", "{name} {amount}"],

    "layout": ["Betting layout, arrow keys move", "Tableau, mit Pfeiltasten bewegen"],
    "history": ["Last numbers, newest first: {numbers}", "Letzte Zahlen, neueste zuerst: {numbers}"],
    "wheel": ["Roulette wheel", "Roulettekessel"],
    "wheel.number": ["Roulette wheel, {number} {color}", "Roulettekessel, {number} {color}"],

    "chip": ["Chip worth {amount}", "Chip zu {amount}"],
    "chips": ["Chip size", "Chipgröße"],
    "bet": ["Your bet", "Einsatz"],
    "left": ["Left", "Übrig"],
    "act.clear": ["Clear", "Zurücknehmen"],
    "act.repeat": ["Repeat", "Wiederholen"],
    "act.ready": ["Ready", "Fertig"],
    "act.sit_out": ["Sit out", "Aussetzen"],
    "act.rebuy": ["New chips", "Neue Chips"],

    "state.ready": ["Ready", "Fertig"],
    "state.sits": ["Pass", "Passt"],
    "state.bet": ["Bet {amount}", "Setzt {amount}"],
    "state.out": ["Out", "Pleite"],
    "state.next": ["Next round", "Nächste Runde"],

    "note.watching": ["Take a seat to bet.", "Zum Setzen Platz nehmen."],
    "note.watching_full": ["You're watching.", "Du schaust zu."],
    "note.next": ["You bet from the next round.", "Du setzt ab der nächsten Runde."],
    "note.start": ["Pick a chip, then click the layout.", "Chip wählen, dann aufs Tableau klicken."],
    "note.placed": ["Press Ready when you are done.", "Fertig drücken, wenn alles liegt."],
    "note.ready": ["Ready. Waiting for the others.", "Fertig. Die anderen setzen noch."],
    "note.sits": ["You sit this round out.", "Du setzt diese Runde aus."],
    "note.broke": ["Not enough for the smallest chip.", "Für den kleinsten Chip reicht es nicht."],
    "note.spinning": ["The wheel is turning.", "Der Kessel dreht sich."],
    "note.won": ["You win {amount}", "Du gewinnst {amount}"],
    "note.lost": ["You lose {amount}", "Du verlierst {amount}"],
    "note.even": ["You get your {amount} back", "Du bekommst deine {amount} zurück"],
    "note.no_bet": ["You had no bet.", "Du hattest nichts gesetzt."],
    "limit.chips": ["Not enough chips for that one.", "Dafür reichen die Chips nicht."],
    "limit.max": ["At most {amount} per spin.", "Höchstens {amount} pro Runde."],
    "limit.spots": ["At most {n} different places.", "Höchstens {n} verschiedene Felder."]
  }/*end messages*/);

  /** A click waits this long for more on the same spot before it is sent. */
  const COLLECT_MS = 350;
  /** ...and no longer than this after the first. */
  const HOLD_MS = 1000;
  /** The host takes about 40 messages in 10 seconds from everybody: a few at once, then one a second. */
  const BURST = 4;
  const REFILL_MS = 1000;
  /** After this a message counts as lost. */
  const LOST_MS = 5000;
  /** Own chips that go off the table, others' that lie on one spot. */
  const OTHERS_SHOWN = 3;

  const SPOTS = RouletteRules.spots();
  const BY_KEY = new Map(SPOTS.map((spot) => [spot.key, spot]));

  function wheelPicture() {
    const per = 360 / RouletteRules.WHEEL.length;
    const at = (r, degrees) => {
      const a = ((degrees - 90) * Math.PI) / 180;
      return `${(r * Math.cos(a)).toFixed(2)} ${(r * Math.sin(a)).toFixed(2)}`;
    };
    const turning = UI.svg("g", {}, RouletteRules.WHEEL.map((number, i) => {
      const from = (i - 0.5) * per;
      const to = (i + 0.5) * per;
      return UI.svg("g", {},
        UI.svg("path", { class: `rl-pocket is-${RouletteRules.color(number)}`,
          d: `M${at(86, from)}A86 86 0 0 1 ${at(86, to)}L${at(56, to)}A56 56 0 0 0 ${at(56, from)}z` }),
        UI.svg("text", { x: 0, y: -74, transform: `rotate(${(i * per).toFixed(2)})` }, String(number)));
    }));
    const ball = UI.svg("circle", { class: "rl-ball", r: 4.6, cx: 0, cy: -92 });
    const svg = UI.svg("svg", { class: "rl-wheel", viewBox: "-100 -100 200 200", role: "img" },
      UI.svg("circle", { class: "rl-track", r: 98 }),
      turning,
      UI.svg("circle", { class: "rl-hub", r: 56 }),
      ball);
    return {
      svg,
      /** `pose` as of RouletteRules.pose; without one the wheel stands and there is no ball. */
      show(pose) {
        UI.attr(turning, "transform", `rotate(${(pose?.wheel ?? 0).toFixed(2)})`);
        UI.attr(ball, "display", pose ? null : "none");
        if (!pose) return;
        const a = ((pose.ball - 90) * Math.PI) / 180;
        const r = 62 + 30 * pose.out;
        UI.attr(ball, "cx", (r * Math.cos(a)).toFixed(2));
        UI.attr(ball, "cy", (r * Math.sin(a)).toFixed(2));
      },
    };
  }

  function mount(root, ctx) {
    const table = Table.create(root, { layout: "row" });
    const t = ctx.t;

    // --- the parts --------------------------------------------------------------------------------

    const wheel = wheelPicture();
    const hub = UI.h("div", { class: "rl-number", hidden: true });
    const ring = Countdown.ring();
    const phaseText = UI.h("span");
    const phase = UI.h("p", { class: "rl-phase" }, ring, phaseText);
    const side = UI.h("div", { class: "rl-side" }, UI.h("div", { class: "rl-wheel-box" }, wheel.svg, hub), phase);

    const readout = UI.h("p", { class: "rl-readout", role: "status" });
    const history = UI.h("ul", { class: "rl-history" });
    const cells = new Map(); // spot key -> button
    const vars = (spot) => ({ "--x": spot.cx, "--y": spot.cy, "--w": spot.w, "--h": spot.h });
    const label = (spot) => {
      if (spot.kind === "straight") return String(spot.numbers[0]);
      if (spot.kind.startsWith("column")) return "2:1";
      return spot.big ? t("field." + spot.kind) : "";
    };
    const grid = UI.h("div", { class: "rl-grid", role: "group", "aria-label": t("layout") }, SPOTS.map((spot) => {
      const tint = spot.kind === "straight" ? RouletteRules.color(spot.numbers[0])
        : spot.kind === "red" || spot.kind === "black" ? spot.kind : null;
      const button = UI.h("button", {
        type: "button", tabindex: "-1", data: { spot: spot.key }, vars: vars(spot),
        class: `rl-spot ${spot.big ? "rl-field" : "rl-edge"} rl-${spot.kind}${tint ? " is-" + tint : ""}`,
      }, UI.h("span", { text: label(spot) }));
      cells.set(spot.key, button);
      return button;
    }));
    const chipLayer = UI.h("div", { class: "rl-chips", "aria-hidden": "true" });
    const board = UI.h("div", { class: "rl-board" }, grid, chipLayer);
    const main = UI.h("div", { class: "rl-main" }, UI.h("div", { class: "rl-line" }, readout, history), board);
    const all = UI.h("div", { class: "rl" }, side, main);
    table.center.append(all);

    const staked = UI.h("b");
    const rest = UI.h("b");
    const money = UI.h("dl", { class: "rl-money" },
      UI.h("div", {}, UI.h("dt", { text: t("bet") }), UI.h("dd", {}, staked)),
      UI.h("div", {}, UI.h("dt", { text: t("left") }), UI.h("dd", {}, rest)));
    table.hand.append(money);
    const chooser = UI.h("div", { class: "rl-chooser", role: "group", "aria-label": t("chips") });
    table.amount.append(chooser);

    // --- what this page knows ----------------------------------------------------------------------

    let view = null; // [pub, state] of the last update
    let round = null;
    let chosen = null; // the value of the chip in hand
    let queue = []; // clicks not sent yet: { key, kind, numbers, amount, since, at }
    const wanted = new Map(); // spot -> { amount expected on it, sentAt }
    let clearing = null; // { from, sentAt } while taking all back is under way
    let readySent = 0;
    let tokens = BURST;
    let refilled = Date.now();
    let pumpTimer = 0;
    let refused = null; // the number of the last refusal seen
    let repeatable = []; // the bets of the last spin this page saw
    let pointed = null; // the spot under the pointer or with keyboard focus
    let warning = "";
    let warningTimer = 0;
    let frame = 0;
    let landTimer = 0;
    let current = SPOTS.find((spot) => spot.key === "straight:0"); // the one tab stop

    const mine = () => view?.[0].seats.find((s) => s.player === view[1].me) ?? null;
    const betting = () => Boolean(view && view[0].phase === "betting" && !view[1].closed && mine());
    const left = () => ctx.remaining(view[0].deadline);

    /** One's own chips by spot, as they will lie once all that is under way has arrived. */
    function own() {
      const lie = new Map();
      const seen = RouletteRules.bets(mine());
      if (!clearing) for (const [key, bet] of seen) lie.set(key, { ...bet, pending: 0 });
      for (const [key, want] of wanted) {
        const there = lie.get(key)?.amount ?? 0;
        if (want.amount > there) {
          const spot = BY_KEY.get(key);
          lie.set(key, { kind: spot.kind, numbers: spot.numbers, amount: want.amount, pending: want.amount - there });
        }
      }
      return lie;
    }

    const total = (lie) => [...lie.values()].reduce((sum, bet) => sum + bet.amount, 0);
    const pendingSum = (lie) => [...lie.values()].reduce((sum, bet) => sum + bet.pending, 0);

    /** What is left to bet with. While all is being taken back, that counts already. */
    function free(lie) {
      const seat = mine();
      if (!seat) return 0;
      const back = clearing ? total(RouletteRules.bets(seat)) : 0;
      return Math.max(0, seat.stack + back - pendingSum(lie));
    }

    // --- sending ----------------------------------------------------------------------------------

    function forget() {
      queue = [];
      wanted.clear();
      clearing = null;
      readySent = 0;
      clearTimeout(pumpTimer);
      pumpTimer = 0;
    }

    function transmit(item) {
      const action = { do: "bet", round, kind: item.kind, amount: item.amount };
      if (item.numbers.length) action.numbers = item.numbers;
      const want = wanted.get(item.key);
      if (want) want.sentAt = Date.now();
      ctx.send(action);
    }

    function pump() {
      clearTimeout(pumpTimer);
      pumpTimer = 0;
      if (!betting()) return;
      const now = Date.now();
      const remaining = left();
      // Near the end nothing may be left behind.
      const refill = remaining < 4000 ? 200 : REFILL_MS;
      const gained = Math.floor((now - refilled) / refill);
      if (gained > 0) {
        tokens = Math.min(BURST, tokens + gained);
        refilled = now;
      }
      const due = (item) => remaining < 2500 || now - item.at >= COLLECT_MS || now - item.since >= HOLD_MS;
      for (let i = 0; i < queue.length && tokens > 0;) {
        if (!due(queue[i])) {
          i++;
          continue;
        }
        if (tokens === BURST) refilled = now;
        tokens--;
        transmit(queue.splice(i, 1)[0]);
      }
      if (queue.length) pumpTimer = setTimeout(pump, 100);
    }

    function put(spot, amount, lie, atOnce) {
      const now = Date.now();
      const item = queue.find((q) => q.key === spot.key);
      if (item) {
        item.amount += amount;
        item.at = now;
      } else {
        queue.push({ key: spot.key, kind: spot.kind, numbers: spot.numbers, amount,
          since: atOnce ? 0 : now, at: atOnce ? 0 : now });
      }
      wanted.set(spot.key, { amount: (lie.get(spot.key)?.amount ?? 0) + amount, sentAt: 0 });
      readySent = 0;
    }

    function warn(text) {
      warning = text;
      clearTimeout(warningTimer);
      warningTimer = setTimeout(() => {
        warning = "";
        draw();
      }, 2500);
    }

    function click(spot) {
      current = spot;
      if (!betting()) return draw();
      const [pub] = view;
      const lie = own();
      const most = pub.options.max_bet;
      if (chosen > free(lie)) warn(t("limit.chips"));
      else if (total(lie) + chosen > most) warn(t("limit.max", { amount: ctx.chips(most) }));
      else if (!lie.has(spot.key) && lie.size >= RouletteRules.MAX_SPOTS) {
        warn(t("limit.spots", { n: RouletteRules.MAX_SPOTS }));
      } else {
        warning = "";
        put(spot, chosen, lie, false);
        pump();
      }
      draw();
    }

    function takeBack() {
      if (!betting()) return;
      const seen = total(RouletteRules.bets(mine()));
      // Something may be on its way that the view does not show yet.
      const sent = [...wanted.values()].some((want) => want.sentAt);
      forget();
      if (seen || sent) {
        clearing = { from: seen, sentAt: Date.now() };
        ctx.send({ do: "clear", round });
      }
      draw();
    }

    function ready() {
      if (!betting() || mine().ready || readySent) return;
      // What was clicked goes first.
      for (const item of queue.splice(0)) transmit(item);
      readySent = Date.now();
      ctx.send({ do: "ready", round });
      draw();
    }

    function canRepeat(lie) {
      if (!betting() || lie.size || !repeatable.length) return false;
      const { min_chip: least, max_bet: most } = view[0].options;
      const sum = repeatable.reduce((n, [, , amount]) => n + amount, 0);
      return sum <= free(lie) && sum <= most && repeatable.every(([, , amount]) => amount >= least);
    }

    function repeat() {
      if (!canRepeat(own())) return;
      for (const [kind, numbers, amount] of repeatable) {
        const spot = BY_KEY.get(RouletteRules.keyOf(kind, numbers));
        if (spot) put(spot, amount, own(), true);
      }
      pump();
      draw();
    }

    // --- words ------------------------------------------------------------------------------------

    function spotName(spot) {
      if (!spot.numbers.length) return t("spot." + spot.kind);
      const [first] = spot.numbers;
      const last = spot.numbers.at(-1);
      const run = spot.kind === "line" || (spot.kind === "street" && first > 0);
      const numbers = run ? `${first}–${last}` : spot.numbers.join(" · ");
      let kind = spot.kind;
      if (first === 0 && kind === "street") kind = "trio";
      if (first === 0 && kind === "corner") kind = "four";
      return t("spot." + kind, { numbers });
    }

    const describe = (spot) => `${spotName(spot)} · ${t("pays", { n: RouletteRules.PAYS[spot.kind] })}`;

    /** Who has what on each spot, oneself first. */
    function onTable(lie) {
      const [pub, state] = view;
      const found = new Map();
      const add = (key, entry) => found.set(key, [...(found.get(key) || []), entry]);
      for (const [key, bet] of lie) add(key, { player: state.me, amount: bet.amount, pending: bet.pending, me: true });
      for (const seat of pub.seats) {
        if (seat.player === state.me) continue;
        for (const [key, bet] of RouletteRules.bets(seat)) {
          add(key, { player: seat.player, amount: bet.amount, me: false });
        }
      }
      return found;
    }

    const who = (entry) => t("there", { name: ctx.name(entry.player), amount: ctx.chips(entry.amount) });

    function note(lie) {
      const [pub, state] = view;
      const seat = mine();
      if (state.closed) return "";
      if (pub.phase === "result") {
        const landed = `${pub.number} ${t("color." + pub.color)}`;
        const winning = pub.winnings.find((w) => w.player === state.me);
        if (winning) return `${landed} · ${netWords(winning)}`;
        return seat ? `${landed} · ${t("note.no_bet")}` : landed;
      }
      if (state.me === null) return t(state.players.length >= 10 ? "note.watching_full" : "note.watching");
      if (!seat) return t("note.next");
      if (pub.phase === "spinning") return lie.size ? t("note.spinning") : t("note.next");
      if (seat.can_rebuy) return t("note.broke");
      if (seat.ready || readySent) return t(lie.size ? "note.ready" : "note.sits");
      return t(lie.size ? "note.placed" : "note.start");
    }

    function netWords(winning) {
      const net = winning.won - winning.bet;
      if (net > 0) return t("note.won", { amount: ctx.chips(net) });
      if (net < 0) return t("note.lost", { amount: ctx.chips(-net) });
      return t("note.even", { amount: ctx.chips(winning.bet) });
    }

    const signed = (n) => (n > 0 ? "+" : n < 0 ? "−" : "±") + ctx.chips(Math.abs(n));

    // --- drawing ----------------------------------------------------------------------------------

    function drawSeats(lie) {
      const [pub, state] = view;
      const seated = new Set(pub.seats.map((s) => s.player));
      const list = pub.seats.map((s) => {
        const me = s.player === state.me;
        const sum = me ? total(lie) : total(RouletteRules.bets(s));
        const winning = pub.phase === "result" ? pub.winnings.find((w) => w.player === s.player) : null;
        const out = pub.phase === "betting" && s.can_rebuy;
        let word = "";
        // Where many sit, the amounts are short.
        const short = pub.seats.length > 7 && winning && Math.abs(winning.won - winning.bet) >= 1000;
        if (winning && short) word = (winning.won > winning.bet ? "+" : "−") + Chips.compact(Math.abs(winning.won - winning.bet));
        else if (winning) word = signed(winning.won - winning.bet);
        else if (out) word = t("state.out");
        else if (pub.phase === "betting" && s.ready) word = t(sum ? "state.ready" : "state.sits");
        else if (pub.phase !== "result" && sum) word = t("state.bet", { amount: ctx.chips(sum) });
        return {
          id: s.player, name: ctx.name(s.player), me, state: word, dim: out,
          stack: me && pub.phase === "betting" ? free(lie) : s.stack,
          winning, ready: pub.phase === "betting" && s.ready,
          betting: !winning && !out && !(pub.phase === "betting" && s.ready) && word !== "",
        };
      });
      for (const p of state.players) {
        if (!seated.has(p.id)) list.push({ id: p.id, name: p.name, me: p.me, state: t("state.next"), dim: true });
      }
      const seats = table.seats(list);
      for (const item of list) {
        const { element } = seats.get(item.id);
        element.style.setProperty("--player", UI.color(item.id));
        element.classList.toggle("is-ready", Boolean(item.ready));
        element.classList.toggle("says-bet", Boolean(item.betting));
        element.classList.toggle("is-winner", Boolean(item.winning && item.winning.won > item.winning.bet));
        element.classList.toggle("is-loser", Boolean(item.winning && item.winning.won < item.winning.bet));
      }
    }

    function drawChips(lie, landed) {
      const lying = onTable(lie);
      const items = SPOTS.filter((spot) => lying.has(spot.key));
      UI.keyed(chipLayer, items, {
        key: (spot) => spot.key,
        create: (spot) => UI.h("div", { class: "rl-pile", data: { spot: spot.key }, vars: {
          ...vars(spot),
          // Below the name of a field; on zero there is room for both.
          "--y": spot.big && spot.h === 1 ? spot.cy + (spot.kind === "straight" ? 0.1 : 0.18) : spot.cy,
        } }),
        update: (element, spot) => {
          const entries = lying.get(spot.key);
          const hit = landed === null ? null : spot.covers.includes(landed);
          element.classList.toggle("is-won", hit === true);
          element.classList.toggle("is-lost", hit === false);
          const signature = JSON.stringify(entries.map((e) => [e.player, e.amount, e.pending > 0, e.me]));
          if (element.dataset.signature === signature) return;
          element.dataset.signature = signature;
          const me = entries.find((e) => e.me);
          const others = entries.filter((e) => !e.me);
          const shown = others.slice(0, OTHERS_SHOWN);
          const parts = shown.map((e, i) => UI.h("span", {
            class: "rl-other", vars: { "--player": UI.color(e.player), "--i": i },
          }, UI.initial(ctx.name(e.player))));
          if (others.length > shown.length) {
            parts.push(UI.h("span", { class: "rl-other rl-more", vars: { "--i": shown.length } },
              `+${others.length - shown.length}`));
          }
          if (me) {
            parts.push(UI.h("span", {
              class: "rl-own" + (me.pending > 0 ? " is-pending" : ""), vars: { "--player": UI.color(me.player) },
            }, Chips.compact(me.amount)));
          }
          element.classList.toggle("has-own", Boolean(me));
          element.style.setProperty("--others", String(parts.length - (me ? 1 : 0)));
          element.replaceChildren(...parts);
        },
      });
      const open = betting();
      for (const spot of SPOTS) {
        const button = cells.get(spot.key);
        const entries = lying.get(spot.key) || [];
        button.classList.toggle("has-chips", entries.length > 0);
        button.classList.toggle("is-hit", landed !== null && spot.big && spot.covers.includes(landed));
        UI.attr(button, "aria-label", [describe(spot), ...entries.map(who)].join(", "));
        UI.attr(button, "aria-disabled", open ? null : "true");
        UI.attr(button, "tabindex", spot === current ? "0" : "-1");
      }
      return lying;
    }

    function drawReadout(lie, lying) {
      let text = warning;
      if (!text && pointed) text = [describe(pointed), ...(lying.get(pointed.key) || []).map(who)].join(" · ");
      if (!text) text = note(lie);
      UI.text(readout, text);
      UI.attr(readout, "title", text);
      readout.classList.toggle("is-warning", Boolean(warning));
      const covered = new Set(pointed?.covers ?? []);
      for (const spot of SPOTS) {
        if (spot.kind === "straight") cells.get(spot.key).classList.toggle("is-covered", covered.has(spot.numbers[0]));
      }
    }

    function drawChooser(lie) {
      const [pub] = view;
      const values = RouletteRules.chips(pub.options.min_chip, pub.options.max_bet);
      if (!values.includes(chosen)) chosen = values[0];
      const open = betting() && !mine().can_rebuy;
      chooser.hidden = !open;
      const spare = free(lie);
      UI.keyed(chooser, values.map((value, i) => ({ value, i })), {
        key: (item) => item.value,
        create: (item) => UI.h("button", { type: "button", class: "rl-choice", on: { click: () => {
          chosen = item.value;
          draw();
        } } }, Chips.disc(item.value)),
        update: (element, item) => {
          UI.attr(element, "aria-pressed", String(item.value === chosen));
          UI.attr(element, "aria-label", t("chip", { amount: ctx.chips(item.value) }));
          UI.attr(element, "data-key", String(item.i + 1));
          UI.attr(element, "title", ctx.chips(item.value));
          UI.attr(element, "aria-keyshortcuts", String(item.i + 1));
          element.classList.toggle("is-short", item.value > spare);
        },
      });
    }

    function drawActions(lie) {
      const [, state] = view;
      const seat = state.closed ? null : mine();
      const actions = [];
      if (betting()) {
        if (seat.can_rebuy) {
          actions.push({ id: "rebuy", key: "b", tone: "primary", label: t("act.rebuy"),
            detail: ctx.chips(view[0].options.stack), disabled: state.busy,
            press: () => { if (betting() && mine().can_rebuy) ctx.send({ do: "rebuy", round }); } });
        }
        // Repeating is for an empty layout, taking back for one with chips: never both.
        if (lie.size) actions.push({ id: "clear", key: "x", tone: "quiet", label: t("act.clear"), press: takeBack });
        else if (repeatable.length) {
          actions.push({ id: "repeat", key: "r", label: t("act.repeat"), disabled: !canRepeat(lie), press: repeat });
        }
        actions.push({ id: "ready", key: "d", tone: lie.size ? "turn" : "plain",
          label: t(lie.size ? "act.ready" : "act.sit_out"), disabled: seat.ready || Boolean(readySent), press: ready });
      }
      Actions.update(table.actions, actions);
      ctx.turn(betting() && !seat.ready && !readySent && !seat.can_rebuy);
    }

    function drawHistory(pub) {
      const numbers = [...pub.history].reverse();
      UI.attr(history, "aria-label", numbers.length ? t("history", { numbers: numbers.join(", ") }) : null);
      // Counted from the first round on, so that a number keeps its node while newer ones come.
      UI.keyed(history, numbers.map((number, i) => ({ number, id: `${numbers.length - i}:${number}` })), {
        key: (item) => item.id,
        create: (item) => UI.h("li", { class: "is-" + RouletteRules.color(item.number) }, String(item.number)),
      });
    }

    // --- the wheel --------------------------------------------------------------------------------

    /** The share of the spin that has passed. */
    const spun = () => 1 - left() / RouletteRules.SPIN_MS;

    /** The number that lies open: of the result, or of a spin whose time is up. */
    function landed() {
      const [pub] = view;
      if (pub.phase === "result") return pub.number;
      return pub.phase === "spinning" && left() === 0 ? pub.number : null;
    }

    function drawWheel() {
      const [pub] = view;
      const number = landed();
      hub.hidden = number === null;
      if (number !== null) {
        UI.text(hub, number);
        hub.className = "rl-number is-" + RouletteRules.color(number);
      }
      UI.attr(wheel.svg, "aria-label", number === null ? t("wheel")
        : t("wheel.number", { number, color: t("color." + RouletteRules.color(number)) }));
      if (pub.phase === "spinning" && number === null) {
        wheel.show(Anim.reduced() ? null : RouletteRules.pose(spun(), pub.number, pub.round));
        return;
      }
      // At rest the ball lies where the last spin left it.
      const rest = number ?? pub.history.at(-1);
      wheel.show(rest === undefined ? null : RouletteRules.pose(1, rest, pub.round));
    }

    function turn() {
      frame = 0;
      const [pub, state] = view;
      if (pub.phase !== "spinning" || state.closed || left() === 0) return draw();
      drawWheel();
      frame = requestAnimationFrame(turn);
    }

    /** Keeps the wheel going until the spin is over, whether or not the views say so yet. */
    function run() {
      const [pub, state] = view;
      cancelAnimationFrame(frame);
      clearTimeout(landTimer);
      frame = 0;
      if (pub.phase !== "spinning" || state.closed || left() === 0) return;
      if (Anim.reduced()) landTimer = setTimeout(draw, left() + 20);
      else frame = requestAnimationFrame(turn);
    }

    function draw() {
      if (!view) return;
      const [pub, state] = view;
      const lie = own();
      const number = landed();
      root.dataset.phase = pub.phase;
      drawSeats(lie);
      const lying = drawChips(lie, number);
      drawReadout(lie, lying);
      drawChooser(lie);
      drawActions(lie);
      drawHistory(pub);
      drawWheel();

      const seat = mine();
      money.hidden = !seat;
      UI.text(staked, ctx.chips(total(lie)));
      UI.text(rest, ctx.chips(pub.phase === "betting" ? free(lie) : seat?.stack ?? 0));

      const winning = pub.phase === "result" ? pub.winnings.find((w) => w.player === state.me) : null;
      UI.text(phaseText, state.closed ? "" : winning ? signed(winning.won - winning.bet) : t("phase." + pub.phase));
      phase.classList.toggle("is-winner", Boolean(winning && winning.won > winning.bet));
      const whole = pub.phase === "betting" ? pub.options.bet_seconds * 1000
        : pub.phase === "spinning" ? RouletteRules.SPIN_MS : RouletteRules.PAUSE_MS;
      Countdown.set(ring, state.closed ? null : pub.deadline, whole);
    }

    // --- the layout: pointer, keyboard and size ----------------------------------------------------

    const spotOf = (target) => BY_KEY.get(target.closest?.(".rl-spot")?.dataset.spot) ?? null;

    function point(spot) {
      if (spot === pointed) return;
      pointed = spot;
      draw();
    }

    grid.addEventListener("click", (event) => {
      const spot = spotOf(event.target);
      if (spot) click(spot);
    });
    grid.addEventListener("pointerover", (event) => point(spotOf(event.target)));
    grid.addEventListener("pointerleave", () => point(null));
    grid.addEventListener("focusin", (event) => {
      const spot = spotOf(event.target);
      if (!spot) return;
      current = spot;
      if (event.target.matches(":focus-visible")) pointed = spot;
      draw();
    });
    grid.addEventListener("focusout", () => point(null));
    grid.addEventListener("keydown", (event) => {
      const step = { ArrowRight: [1, 0], ArrowLeft: [-1, 0], ArrowDown: [0, 1], ArrowUp: [0, -1] }[event.key];
      const from = spotOf(event.target);
      if (!step || !from || event.ctrlKey || event.metaKey || event.altKey) return;
      event.preventDefault();
      const next = RouletteRules.neighbor(SPOTS, from, ...step);
      if (next) cells.get(next.key).focus();
    });

    // The layout gets what it needs first, the wheel what is beside it.
    function size() {
      // Two pixels to spare, so that rounding cuts off no edge.
      const width = all.clientWidth - 2;
      const height = all.clientHeight;
      if (width <= 0 || !height) return;
      const em = parseFloat(getComputedStyle(all).fontSize);
      const gap = 0.6 * em;
      let beside = Math.min(height - 1.9 * em, width * 0.24, 24 * em);
      let cw = (width - beside - gap) / 14;
      // One pixel to spare below, for the border of the lowest fields.
      const ch = Math.min((height - 1.75 * em - 1) / RouletteRules.HEIGHT, cw * 1.45);
      cw = Math.min(cw, ch * 1.5);
      beside = Math.max(0, Math.min(width - gap - 14 * cw, height - 1.9 * em, 24 * em));
      for (const [name, value] of [["--cw", cw], ["--ch", ch], ["--side", beside]]) {
        all.style.setProperty(name, `${value.toFixed(2)}px`);
      }
    }
    const observer = new ResizeObserver(size);
    observer.observe(all);

    return {
      update(pub, priv, state) {
        if (!pub || !Array.isArray(pub.seats) || !pub.options) return;
        view = [pub, state];
        const seat = mine();
        // Whoever stood up has nothing on the way any more.
        if (pub.round !== round || pub.phase !== "betting" || state.closed || !seat) forget();
        round = pub.round;
        const seen = RouletteRules.bets(seat);
        if (pub.phase !== "betting" && seen.size) repeatable = seat.bets;
        const sum = total(seen);
        if (clearing && (sum === 0 || sum !== clearing.from || Date.now() - clearing.sentAt > LOST_MS)) {
          clearing = null;
        }
        for (const [key, want] of wanted) {
          const arrived = !clearing && (seen.get(key)?.amount ?? 0) >= want.amount;
          if (arrived || (want.sentAt && Date.now() - want.sentAt > LOST_MS)) wanted.delete(key);
        }
        if (seat?.ready || Date.now() - readySent > LOST_MS) readySent = 0;
        const number = state.refusal?.number ?? null;
        if (number !== refused) {
          refused = number;
          // Something did not arrive as it was meant: believe the view, and keep what is not sent.
          if (number !== null && !state.initial) {
            for (const [key, want] of wanted) if (want.sentAt) wanted.delete(key);
            clearing = null;
            readySent = 0;
          }
        }
        draw();
        size();
        run();
      },
      unmount() {
        observer.disconnect();
        cancelAnimationFrame(frame);
        clearTimeout(landTimer);
        clearTimeout(pumpTimer);
        clearTimeout(warningTimer);
      },
    };
  }

  // Drawn here: alternating pockets around a hub.
  function emblem() {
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
    emblem,
    options: [
      { key: "stack", type: "number", label: "option.stack", default: 1000, min: 10, max: 1000000, step: 100 },
      { key: "min_chip", type: "choice", label: "option.min_chip", default: 5,
        choices: [{ value: 1, text: "1" }, { value: 5, text: "5" }, { value: 25, text: "25" }, { value: 100, text: "100" }] },
      { key: "max_bet", type: "number", label: "option.max_bet", default: 1000, min: 1, max: 1000000, step: 100 },
      { key: "bet_seconds", type: "choice", label: "option.bet_seconds", default: 30,
        choices: [{ value: 20, text: "20" }, { value: 30, text: "30" }, { value: 45, text: "45" }, { value: 60, text: "60" }] },
    ],
    wire: RouletteRules.options,
    summary(options, ctx) {
      const { stack, min_chip: min, max_bet: max, bet_seconds: seconds } = options;
      if (![stack, min, max, seconds].every((n) => typeof n === "number")) return "";
      return ctx.t("summary", { stack: ctx.chips(stack), min: ctx.chips(min), max: ctx.chips(max),
        seconds: ctx.chips(seconds) });
    },
    mount,
  });
})();
