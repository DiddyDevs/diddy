// The parent supplies only a message channel. The player runs from the
// application bundle and treats all received commands as data.
let port;
export const diddy = {
  send(text) { port?.postMessage(text); },
  listen(callback) {
    addEventListener("message", function start(event) {
      if (parent === self || event.source !== parent || event.origin !== location.origin ||
          event.data !== "watch-together" || !event.ports[0]) return;
      removeEventListener("message", start);
      port = event.ports[0];
      port.onmessage = event => callback(event.data);
      port.postMessage(null);
    });
  }
};
