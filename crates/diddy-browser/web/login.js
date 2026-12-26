// The callback page is on the application origin. The issuer may isolate
// its window, so delivery must not depend on window.opener.
globalThis.diddyRedirectUri = () => new URL("/callback.html", location.origin).href;
globalThis.diddyListen = (state, receive) => {
  const channel = new BroadcastChannel("diddy-login-" + state);
  channel.onmessage = ({data}) => {
    if (typeof data === "string" && data.startsWith("?") && data.length <= 16384) {
      receive("/" + data);
    }
  };
  return channel;
};
globalThis.diddyCloseListener = channel => {
  channel.onmessage = null;
  channel.close();
};

// Reserve the tab during the click. The user can retry with the existing
// link in the sign-in view if popups are blocked.
globalThis.diddyLoginTab = () => {
  const tab = window.open("about:blank", "_blank");
  if (tab) tab.opener = null;
  return tab;
};
globalThis.diddyNavigate = (tab, url) => {
  if (!url) return tab?.close();
  const target = new URL(url);
  if (!["https:", "http:"].includes(target.protocol)) throw new Error("Invalid login URL");
  if (tab && !tab.closed) tab.location.replace(target.href);
  else window.open(target.href, "_blank", "noopener");
};
