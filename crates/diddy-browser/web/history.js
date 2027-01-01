// The browser's history follows Diddy, so that back closes what Diddy has open instead of leaving
// the page (crates/diddy-ui/src/views/root/browser_back.rs). Each entry carries its number and
// nothing else: the address stays as it is, as room names do not belong into the history.
let at = 0;
let arrived;
// A move of Diddy's own is under way.
let going = false;
let guarded = false;

const entry = number => ({diddy:number});

globalThis.diddyHistoryStart = callback => {
  arrived = callback;
  // After a reload the page is still on the entry it was on.
  if (history.state?.diddy === undefined) history.replaceState(entry(0), "");
  at = history.state.diddy;
  return at;
};
globalThis.diddyHistoryPush = number => {
  history.pushState(entry(number), "");
  at = number;
};
globalThis.diddyHistoryGo = delta => {
  going = true;
  history.go(delta);
};

// While a call runs the browser asks before the page goes. Not otherwise: nothing is lost then.
const ask = event => {
  event.preventDefault();
  event.returnValue = "";
};
globalThis.diddyHistoryGuard = on => {
  if (on === guarded) return;
  guarded = on;
  window[on ? "addEventListener" : "removeEventListener"]("beforeunload", ask);
};

window.addEventListener("popstate", event => {
  const number = event.state?.diddy;
  if (!arrived || number === undefined) return;
  const panel = document.getElementById("access");
  // The screen reader controls lie over the app: back closes them first, and the app stays where
  // it was.
  if (!going && number < at && panel?.open) {
    panel.close();
    history.pushState(entry(at), "");
    return;
  }
  going = false;
  at = number;
  arrived(number);
});
