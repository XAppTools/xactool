use super::{Source, Traits, set_length, words};
use anyhow::{Result, ensure};
use lzfse_rust::LzfseEncoder;

// CSS Color 4, lin_P3_to_XYZ and XYZ_to_lin_sRGB, combined at D65.
fn p3_to_extended(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|c| {
        if c.abs() <= 0.04045 {
            c / 12.92
        } else {
            c.signum() * ((c.abs() + 0.055) / 1.055).powf(2.4)
        }
    });
    [
        1.22494 * r - 0.22494 * g,
        -0.042057 * r + 1.042057 * g,
        -0.019638 * r - 0.078636 * g + 1.098274 * b,
    ]
    .map(|c| {
        if c.abs() <= 0.0031308 {
            12.92 * c
        } else {
            c.signum() * (1.055 * c.abs().powf(1. / 2.4) - 0.055)
        }
    })
}
impl Source<'_> {
    // Extended sRGB, premultiplied RGBA half floats. Use the unchunked
    // LZFSE representation found in Xcode's wide-gamut simulator sheets.
    pub fn wide(
        &self,
        image: &image::Rgba32FImage,
        t: Traits,
        p3: bool,
        encoder: &mut LzfseEncoder,
    ) -> Result<Vec<u8>> {
        let mut out = self.header(
            t.intent as u32,
            100 * u32::from(t.scale),
            b"WBGR",
            4,
            12,
            None,
        );
        let stride = (self.width as usize * 8).next_multiple_of(32);
        let mut raw = vec![0u8; stride * self.height as usize];
        let mut opaque = true;
        for (row, dst) in image.rows().zip(raw.chunks_exact_mut(stride)) {
            for (p, sample) in row.zip(dst.chunks_exact_mut(8)) {
                let [r, g, b, a] = p.0;
                let rgb = if p3 {
                    p3_to_extended([r, g, b])
                } else {
                    [r, g, b]
                };
                opaque &= a == 1.;
                for (bytes, v) in
                    sample
                        .chunks_exact_mut(2)
                        .zip([rgb[0] * a, rgb[1] * a, rgb[2] * a, a])
                {
                    let value = half::f16::from_f32(v);
                    ensure!(value.is_finite(), "Invalid half float sample");
                    bytes.copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        let start = out.len();
        out.extend(b"MLEC");
        words(&mut out, &[if opaque { 2 } else { 0 }, 4, 0]);
        encoder.encode_bytes(&raw, &mut out)?;
        set_length(&mut out, start + 12, start + 16)?;
        set_length(&mut out, 180, start)?;
        Ok(out)
    }
}
