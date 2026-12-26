// A background may be much larger than the settings storage quota. Commit
// its key and bytes together and keep at most one file for the application.
async function background(mode, action) {
  const db = await new Promise((resolve, reject) => {
    const open = indexedDB.open("diddy-background", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("media");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => resolve(open.result);
  });
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction("media", mode);
      const request = action(tx.objectStore("media"));
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = () => reject(tx.error);
    });
  } finally {
    db.close();
  }
}
globalThis.diddyKeepBackground = (path, data) => {
  const bytes = data.slice();
  return background("readwrite", store => store.put({path, bytes}, "current"));
};
globalThis.diddyForgetBackground = () => {
  void background("readwrite", store => store.delete("current")).catch(() => {});
};
globalThis.diddyReadBackground = async path => {
  const entry = await background("readonly", store => store.get("current"));
  if (entry?.path !== path) throw new Error("Missing background");
  return entry.bytes;
};
