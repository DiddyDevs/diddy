// Diddy patch: a picture of a video from its planes (I420), in the size it is shown.

struct Sizes {
    source: vec2<u32>,
    shown: vec2<u32>,
}

@group(0) @binding(0) var<uniform> sizes: Sizes;
// The brightness, and below it the two colours side by side (`Packing`).
@group(0) @binding(1) var planes: texture_2d<f32>;

// One triangle that covers everything.
@vertex
fn vs_planar(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// The average of the area that `pixel` covers of one plane, as `scale.rs` in
// diddy-call has it: small text stays legible. Below one sample the area grows to one, which
// interpolates. Beyond the edge the picture goes on as it ends.
fn covered(origin: vec2<u32>, size: vec2<u32>, pixel: vec2<f32>) -> f32 {
    let ratio = vec2<f32>(size) / vec2<f32>(sizes.shown);
    let reach = max(ratio, vec2<f32>(1.0)) * 0.5;
    let low = pixel * ratio - reach;
    let high = pixel * ratio + reach;
    let begin = vec2<i32>(floor(low));
    let stop = vec2<i32>(ceil(high));
    let edge = vec2<i32>(size) - 1;
    var sum = 0.0;
    for (var y = begin.y; y < stop.y; y++) {
        let down = min(high.y, f32(y) + 1.0) - max(low.y, f32(y));
        for (var x = begin.x; x < stop.x; x++) {
            let across = min(high.x, f32(x) + 1.0) - max(low.x, f32(x));
            let place = vec2<i32>(origin) + clamp(vec2<i32>(x, y), vec2<i32>(0), edge);
            sum += down * across * textureLoad(planes, place, 0).r;
        }
    }
    return sum / (4.0 * reach.x * reach.y);
}

@fragment
fn fs_planar(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let colours = (sizes.source + 1u) / 2u;
    let y = covered(vec2<u32>(0u), sizes.source, position.xy);
    let u = covered(vec2<u32>(0u, sizes.source.y), colours, position.xy);
    let v = covered(vec2<u32>(colours.x, sizes.source.y), colours, position.xy);
    // BT.601 limited range, which is what WebRTC encodes.
    let light = 1.164383 * (y - 16.0 / 255.0);
    let blue = u - 128.0 / 255.0;
    let red = v - 128.0 / 255.0;
    let rgb = vec3<f32>(
        light + 1.596027 * red,
        light - 0.391762 * blue - 0.812968 * red,
        light + 2.017232 * blue,
    );
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
