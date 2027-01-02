// The pictures of videos. Where the browser can copy a canvas to a texture itself, it gets the
// canvas and no pixel passes through this page or Rust (`vendor/gpui_renderer_wgpu/src/canvases.rs`).

// WebGL 2 always can. Not every browser with WebGPU can, and which of the two draws is up to Rust:
// without the call, pixels work with both.
const copiesCanvases = () =>
  !globalThis.GPUQueue || "copyExternalImageToTexture" in GPUQueue.prototype;

// What `video` shows now, in this size: on a canvas, or as RGBA where the browser cannot copy one.
// `holder` keeps the canvas for the next picture.
export function picture(holder, video, width, height) {
  const copies = copiesCanvases();
  let {canvas} = holder;
  // A new one for a new size: what is on the old one may not have been drawn yet.
  if (canvas?.width !== width || canvas.height !== height) {
    canvas = holder.canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
  }
  const context = canvas.getContext("2d", {willReadFrequently:!copies});
  context.drawImage(video, 0, 0, width, height);
  return copies ? canvas : new Uint8Array(context.getImageData(0, 0, width, height).data.buffer);
}
