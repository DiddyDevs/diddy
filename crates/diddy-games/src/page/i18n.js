"use strict";
// Texts in English and German.
//
//   I18n.add(namespace, { "key": ["English", "Deutsch"], ... })
//
// The shell's texts are in the namespace "shared"; a game adds its own under its kind and may use
// the shared ones too. The object between the two "messages" comments must be plain JSON: the
// tests of page.rs read it there. `{name}` stands for a value. With `{ n: 1 }`, "key.one" is used
// where there is one.
const I18n = (() => {
  const tables = new Map();
  let index = 0;
  let tag = "en";

  function find(namespace, key) {
    for (const table of [tables.get(namespace), tables.get("shared")]) {
      if (table && Object.hasOwn(table, key)) return table[key];
    }
    return null;
  }

  return Object.freeze({
    add(namespace, messages) {
      tables.set(namespace, Object.assign(tables.get(namespace) || {}, messages));
    },
    setLanguage(language) {
      tag = String(language || "en");
      index = tag.toLowerCase().startsWith("de") ? 1 : 0;
    },
    /** "en" or "de". */
    language: () => (index === 1 ? "de" : "en"),
    has: (namespace, key) => find(namespace, key) !== null,
    t(namespace, key, values) {
      const one = values && values.n === 1 ? find(namespace, key + ".one") : null;
      const entry = one || find(namespace, key);
      if (!entry) return key;
      return entry[index].replace(/\{(\w+)\}/g, (whole, name) =>
        values && Object.hasOwn(values, name) ? String(values[name]) : whole);
    },
  });
})();

I18n.add("shared", /*messages*/{
  "game.poker": ["Poker", "Poker"],
  "game.last_card": ["Last Card", "Last Card"],
  "game.blackjack": ["Blackjack", "Blackjack"],
  "game.roulette": ["Roulette", "Roulette"],

  "choose.title": ["Play a game", "Was spielen wir?"],
  "choose.open": ["Open table", "Tisch eröffnen"],
  "choose.settings": ["Table settings", "Tischeinstellungen"],
  "players.range": ["{min} to {max} players", "{min} bis {max} Spieler"],
  "players.count": ["{n} players", "{n} Spieler"],
  "players.count.one": ["1 player", "1 Spieler"],

  "host.other": ["{name}'s table", "Tisch von {name}"],
  "host.own": ["Your table", "Dein Tisch"],
  "you": ["You", "Du"],
  "seat.free": ["Free", "Frei"],
  "seat.dealer": ["Dealer", "Geber"],
  "lobby.seats": ["{n} of {max} seats taken", "{n} von {max} Plätzen besetzt"],
  "lobby.need": ["{n} more players needed", "Noch {n} Spieler nötig"],
  "lobby.need.one": ["1 more player needed", "Noch 1 Spieler nötig"],
  "lobby.ready": ["Ready when you are.", "Du kannst starten."],
  "lobby.wait": ["Waiting for {name} to start", "Los geht’s, sobald {name} startet"],
  "lobby.join": ["Join", "Mitspielen"],
  "lobby.joining": ["Asking for a seat…", "Platz wird angefragt…"],
  "lobby.leave": ["Leave seat", "Platz verlassen"],
  "lobby.start": ["Start game", "Spiel starten"],

  "close.button": ["Close table", "Tisch schließen"],
  "close.question": ["Close the table for everyone?", "Den Tisch für alle schließen?"],
  "close.detail": ["The game ends and the chips are gone.", "Das Spiel endet und die Chips sind weg."],
  "close.keep": ["Keep it open", "Offen lassen"],
  "closed.note": ["The table is closed.", "Der Tisch ist geschlossen."],
  "closed.new": ["New table", "Neuer Tisch"],

  "watching": ["You're watching", "Du schaust zu"],
  "wait.connect": ["Connecting to the call…", "Verbindung zum Anruf wird aufgebaut…"],
  "wait.ended": ["The call has ended.", "Der Anruf ist beendet."],
  "game.unknown": ["This version can't show this game.", "Diese Version kann dieses Spiel nicht anzeigen."],
  "game.broken": ["The game could not be shown.", "Das Spiel konnte nicht angezeigt werden."],

  "turn": ["Your turn", "Du bist dran"],
  "countdown": ["{n} seconds left", "Noch {n} Sekunden"],
  "countdown.one": ["1 second left", "Noch 1 Sekunde"],
  "amount.label": ["Amount", "Betrag"],
  "amount.less": ["Less", "Weniger"],
  "amount.more": ["More", "Mehr"],
  "chips.label": ["{amount} chips", "{amount} Chips"],
  "chips.label.one": ["1 chip", "1 Chip"],

  "card.hidden": ["Face-down card", "Verdeckte Karte"],
  "card.name": ["{rank} of {suit}", "{suit}-{rank}"],
  "card.rank.J": ["Jack", "Bube"],
  "card.rank.Q": ["Queen", "Dame"],
  "card.rank.K": ["King", "König"],
  "card.rank.A": ["Ace", "Ass"],
  "card.suit.c": ["clubs", "Kreuz"],
  "card.suit.d": ["diamonds", "Karo"],
  "card.suit.h": ["hearts", "Herz"],
  "card.suit.s": ["spades", "Pik"],

  "refusal.not_available": ["This game can't be played yet.", "Dieses Spiel kann noch nicht gespielt werden."],
  "refusal.player_count": ["The number of players doesn't fit this game.", "Die Zahl der Spieler passt nicht zu diesem Spiel."],
  "refusal.bad_options": ["These table settings don't work.", "Diese Tischeinstellungen funktionieren nicht."],
  "refusal.bad_action": ["That move couldn't be read.", "Dieser Zug konnte nicht gelesen werden."],
  "refusal.not_seated": ["Only players at the table can do that.", "Das geht nur mit einem Platz am Tisch."],
  "refusal.already_seated": ["You already have a seat.", "Du sitzt schon am Tisch."],
  "refusal.encryption_required": ["This game deals hidden cards and needs encryption, which doesn't work between your device and the host's. You can watch.", "Dieses Spiel verteilt verdeckte Karten und braucht Verschlüsselung, die zwischen deinem Gerät und dem des Gastgebers nicht klappt. Du kannst zuschauen."],
  "refusal.table_full": ["The table is full.", "Der Tisch ist voll."],
  "refusal.not_your_turn": ["It's not your turn.", "Du bist nicht dran."],
  "refusal.not_allowed": ["That isn't possible right now.", "Das geht gerade nicht."],
  "refusal.bet_too_small": ["That bet is too small.", "Der Einsatz ist zu niedrig."],
  "refusal.bet_too_large": ["That bet is too high.", "Der Einsatz ist zu hoch."],
  "refusal.not_enough_chips": ["You don't have enough chips.", "Du hast nicht genug Chips."]
}/*end messages*/);
