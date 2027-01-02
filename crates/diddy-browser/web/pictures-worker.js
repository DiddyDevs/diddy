// The worker of pictures.js: decodes a picture, scales it and answers with its BGRA pixels.

function read(source, width, height) {
  const context = new OffscreenCanvas(width, height).getContext("2d", {willReadFrequently:true});
  if (source) context.drawImage(source, 0, 0);
  else {
    context.fillStyle = "rgb(200 100 50)";
    context.fillRect(0, 0, width, height);
    context.fillStyle = "rgb(20 220 120)";
    context.fillRect(0, 0, width / 2, height);
  }
  return context.getImageData(0, 0, width, height).data;
}

// Against fingerprinting some browsers hand out noise or white instead of what was drawn. An
// error here tells the page not to use this worker. A difference nobody sees is fine.
const sample = read(undefined, 16, 16);
for (let at = 0; at < sample.length; at += 4) {
  const drawn = at / 4 % 16 < 8 ? [20, 220, 120, 255] : [200, 100, 50, 255];
  if (drawn.some((value, channel) => Math.abs(sample[at + channel] - value) > 4)) {
    throw new Error("This browser does not hand out pixels");
  }
}

// Scaling is a second step: that way it cannot get in the way of turning the picture upright.
async function decode({file, type, width, height, toWidth, toHeight}) {
  let bitmap = await createImageBitmap(new Blob([file], {type}), {
    imageOrientation:"from-image", colorSpaceConversion:"none",
  });
  try {
    if (bitmap.width !== width || bitmap.height !== height) throw new Error("Unexpected size");
    if (toWidth !== width || toHeight !== height) {
      const whole = bitmap;
      bitmap = await createImageBitmap(whole, {
        resizeWidth:toWidth, resizeHeight:toHeight, resizeQuality:"high",
      }).finally(() => whole.close());
      if (bitmap.width !== toWidth || bitmap.height !== toHeight) throw new Error("Not scaled");
    }
    const pixels = read(bitmap, toWidth, toHeight);
    for (let at = 0; at < pixels.length; at += 4) {
      const red = pixels[at];
      pixels[at] = pixels[at + 2];
      pixels[at + 2] = red;
    }
    return pixels.buffer;
  } finally {
    bitmap.close();
  }
}

globalThis.onmessage = async ({data}) => {
  try {
    const pixels = await decode(data);
    postMessage({id:data.id, pixels}, [pixels]);
  } catch (error) {
    postMessage({id:data.id, error:String(error)});
  }
};
