let player;
function close(media) {
  if (!media) return;
  const {video, url} = media;
  video.pause();
  video.removeAttribute("src");
  video.load();
  URL.revokeObjectURL(url);
}
function open(data, muted) {
  const video = document.createElement("video");
  const url = URL.createObjectURL(new Blob([data.slice()]));

  video.playsInline = true;
  video.muted = muted;
  video.src = url;
  return {video, url, canvas:document.createElement("canvas")};
}
globalThis.diddyOpenVideo = (data, start, muted) => {
  close(player);
  player = open(data, muted);
  const {video} = player;
  if (start > 0) video.currentTime = start;
  void video.play().catch(() => {});
};
globalThis.diddyVideo = (action, value) => {
  if (!player) return;
  const {video} = player;
  switch (action) {
    case "toggle": return video.paused ? void video.play().catch(() => {}) : video.pause();
    case "pause": return video.pause();
    case "seek": if (Number.isFinite(video.duration)) video.currentTime = value*video.duration; break;
    case "mute": video.muted = Boolean(value); break;
    case "close": close(player); player = undefined; break;
  }
};
globalThis.diddyVideoFrame = (width, height) => sample(player,width,height);
function sample(player,width,height) {
  if (!player || player.video.error) return [];
  const {video, canvas} = player;
  if (video.ended) return [true];
  const info = [video.currentTime, video.duration, video.paused, video.readyState < 2];
  if (video.readyState < 2 || !video.videoWidth || player.time === video.currentTime) return info;
  player.time = video.currentTime;
  const scale = Math.min(1, 1920/video.videoWidth, 1080/video.videoHeight,
    Math.max(width/video.videoWidth, height/video.videoHeight));
  const w = Math.max(1, Math.round(video.videoWidth*scale));
  const h = Math.max(1, Math.round(video.videoHeight*scale));
  if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
  const ctx = canvas.getContext("2d", {willReadFrequently:true});
  ctx.drawImage(video, 0, 0, w, h);
  return [...info, w, h, ctx.getImageData(0, 0, w, h).data.buffer];
}
globalThis.diddyOpenBackdrop = data => {
  const media = open(data, true);
  media.video.loop = true;
  return media;
};
globalThis.diddyRunBackdrop = ({video}, active, volume) => {
  video.volume = volume;
  video.muted = !volume;
  if (!active) video.pause();
  else if (video.paused) void video.play().catch(() => {});
};
globalThis.diddyBackdropFrame = media => sample(media, 854, 480);
globalThis.diddyCloseBackdrop = close;
