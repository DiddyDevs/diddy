"use strict";
// Diddy's side of a plugin's page (`set-page` in plugin.wit), served as diddy.js next to it.
//   diddy.send(text)      reaches the plugin as a `page` event (`message`), in order.
//   diddy.listen(fn)      calls fn(text) for each `page-post` of the plugin; texts that came
//                         before the page listened are handed over first.
// Protocol with Diddy (see page.rs): long-poll GET poll[?after=N] -> {"next": N, "items":
// [{"message": text} | {"reload": true}]}, and POST report {"messages": [text, ...]}.
(() => {
  const BASE = location.pathname.replace(/[^/]*$/, "");
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  // --- Diddy -> page -------------------------------------------------------------------------
  const inbox = [];
  let listener = null;

  function deliver(text) {
    if (listener === null) {
      inbox.push(text);
      return;
    }
    try {
      listener(text);
    } catch (error) {
      console.error(error);
    }
  }

  async function poll() {
    let after = null;
    for (;;) {
      try {
        const response = await fetch(BASE + "poll" + (after === null ? "" : "?after=" + after), {
          cache: "no-store",
        });
        if (!response.ok) throw new Error(String(response.status));
        const body = await response.json();
        after = body.next;
        for (const item of body.items) {
          if (item.reload === true) {
            location.reload();
            return;
          }
          if (typeof item.message === "string") deliver(item.message);
        }
      } catch (error) {
        await sleep(1000);
      }
    }
  }

  // --- page -> Diddy: in order, one request at a time ----------------------------------------
  const outbox = [];
  let sending = false;

  async function flush() {
    if (sending) return;
    sending = true;
    while (outbox.length > 0) {
      const messages = outbox.splice(0, outbox.length);
      try {
        await fetch(BASE + "report", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ messages }),
        });
      } catch (error) {
        await sleep(1000);
      }
    }
    sending = false;
  }

  window.diddy = Object.freeze({
    send(text) {
      outbox.push(String(text));
      flush();
    },
    listen(callback) {
      listener = callback;
      inbox.splice(0, inbox.length).forEach(deliver);
    },
  });

  poll();
})();
