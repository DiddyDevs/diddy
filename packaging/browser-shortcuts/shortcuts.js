// activeTab grants access only after a click. No persistent host permission.
chrome.action.onClicked.addListener(async tab => {
  const {tabId} = await chrome.storage.session.get("tabId");
  if (tabId !== undefined) {
    await chrome.storage.session.clear();
    await chrome.action.setBadgeText({tabId, text:""}).catch(() => {});
    if (tabId === tab.id) return;
  }
  const url = new URL(tab.url);
  if (url.protocol !== "https:" && !["localhost", "127.0.0.1"].includes(url.hostname)) return;
  await chrome.storage.session.set({tabId:tab.id, origin:url.origin});
  await chrome.action.setBadgeText({tabId:tab.id, text:"ON"});
});
chrome.commands.onCommand.addListener(async command => {
  if (!["mic", "sound"].includes(command)) return;
  const {tabId, origin} = await chrome.storage.session.get(["tabId", "origin"]);
  if (tabId === undefined) return;
  try {
    await chrome.scripting.executeScript({
      target:{tabId}, args:[origin, command],
      func:(expected, action) => {
        if (location.origin === expected && location.pathname === "/") {
          document.dispatchEvent(new Event("diddy-" + action));
        }
      },
    });
  } catch {
    await chrome.storage.session.clear();
  }
});
