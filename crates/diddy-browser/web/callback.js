const query = location.search;
history.replaceState(null, "", location.pathname);
const states = new URLSearchParams(query).getAll("state");
if (states.length === 1 && states[0] && query.length <= 16384) {
  const channel = new BroadcastChannel("diddy-login-" + states[0]);
  channel.postMessage(query);
  channel.close();
  window.close();
}
