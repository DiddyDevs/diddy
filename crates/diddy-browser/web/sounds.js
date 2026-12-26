// The library and its previews use synchronous reads. Keep each replacement
// (file name and contents) in one storage record so quota failures are atomic.
const key = path => "diddy.audio." + path;
globalThis.diddyStoreAudio = (path, name, bytes) => {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 16384) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 16384));
  }
  localStorage.setItem(key(path), JSON.stringify([name,btoa(binary)]));
};
globalThis.diddyReadAudio = path => {
  const record = JSON.parse(localStorage.getItem(key(path)));
  return record && Uint8Array.from(atob(record[1]), c => c.charCodeAt(0));
};
globalThis.diddyAudioName = path => JSON.parse(localStorage.getItem(key(path)))?.[0];
globalThis.diddyRemoveAudio = path => localStorage.removeItem(key(path));
