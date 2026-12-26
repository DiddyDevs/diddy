pub(crate) fn prepare_clip(samples: &[f32], channels: u16, rate: u32, volume: u8) -> Vec<f32> {
    if channels == 0 || rate == 0 {
        return Vec::new();
    }
    let mut mono = Vec::new();
    downmix(samples, usize::from(channels), &mut mono);
    let mut output = Vec::new();
    Resampler::new(rate, SAMPLE_RATE).process(&mono, &mut output);
    let gain = f32::from(volume.min(100)) / 100.0;
    for sample in &mut output {
        *sample *= gain;
    }
    output
}
