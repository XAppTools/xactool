use super::{Source, set_length, words};
use anyhow::{Result, ensure};

// CSS Color 4, lin_P3_to_XYZ and XYZ_to_lin_sRGB, combined at D65.
pub(crate) fn p3_to_extended(rgb: [f32; 3]) -> [f32; 3] {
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

pub fn display_p3(profile: &moxcms::ColorProfile) -> bool {
    let p = moxcms::ColorProfile::new_display_p3();
    [
        (profile.red_colorant, p.red_colorant),
        (profile.green_colorant, p.green_colorant),
        (profile.blue_colorant, p.blue_colorant),
    ]
    .iter()
    .all(|(a, b)| {
        (a.x - b.x)
            .abs()
            .max((a.y - b.y).abs())
            .max((a.z - b.z).abs())
            < 0.002
    })
}

pub struct Extended {
    pub(super) bytes: Vec<u8>,
    pub(super) opaque: bool,
}

// ICC s15Fixed16 colorants and type 3 TRC. Use the fixed-point path only
// for the standard profile. Other profiles still go through moxcms.
pub(crate) fn standard_p3(p: &moxcms::ColorProfile) -> bool {
    let xyz = [p.red_colorant, p.green_colorant, p.blue_colorant]
        .map(|c| [c.x, c.y, c.z].map(|v| (v * 65536.).round() as i32));
    xyz == [
        [33759, 15807, -69],
        [19135, 45367, 2745],
        [10296, 4363, 51385],
    ] && srgb_curve(p)
}
fn srgb_curve(p: &moxcms::ColorProfile) -> bool {
    [&p.red_trc, &p.green_trc, &p.blue_trc]
        .into_iter()
        .all(|trc| {
            matches!(trc, Some(moxcms::ToneReprCurve::Parametric(v)) if
                v.iter().map(|x| (x*65536.).round() as i32).eq([157286,62119,3417,5072,2651]))
        })
}

impl Extended {
    // CoreGraphics rounds linear, encoded and premultiplied components separately.
    // See rules_applecross docs/clean-room/actool.md, Colour-managed PNGs.
    pub(crate) fn convert_p3(img: &mut image::RgbaImage) -> Option<Self> {
        Self::convert_profile(img, P3_MATRIX, true)
    }
    fn convert_profile(
        img: &mut image::RgbaImage,
        matrix: [[i32; 3]; 3],
        wide: bool,
    ) -> Option<Self> {
        let linear: [i32; 256] = std::array::from_fn(|i| {
            let x = i as f64 / 255.;
            let l = if x < 2651. / 65536. {
                x * 5072. / 65536.
            } else {
                ((x * 62119. + 3417.) / 65536.).powf(157286. / 65536.)
            };
            (l * 4096.).round() as i32
        });
        let mut bytes = Vec::with_capacity(if wide { img.len() * 2 } else { 0 });
        let mut opaque = true;
        let mut outside = false;
        for pixel in img.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            opaque &= a == 255;
            let alpha = (257 * i32::from(a) + 8) >> 4;
            let [r, g, b] = [r, g, b].map(|x| linear[x as usize]);
            for (dst, [u, v, w]) in pixel.0.iter_mut().zip(matrix) {
                let k = (u * r + v * g + w * b + 8192) >> 14;
                let x = f64::from(k.abs()) / 4096.;
                let value = if x <= 0.0031308 {
                    12.92 * x
                } else {
                    1.055 * x.powf(1. / 2.4) - 0.055
                };
                let encoded = k.signum() * (value * 4096.).round() as i32;
                *dst = ((encoded * 255 + 2048) >> 12).clamp(0, 255) as u8;
                if !wide {
                    continue;
                }
                let premul = (encoded * alpha + 2048) >> 12;
                outside |= premul <= -103 || premul >= 4110;
                bytes.extend(half::f16::from_f32(premul as f32 / 4096.).to_le_bytes());
            }
            if wide {
                bytes.extend(half::f16::from_f32(alpha as f32 / 4096.).to_le_bytes());
            }
        }
        outside.then_some(Self { bytes, opaque })
    }

    pub fn from_pixels(
        pixels: impl Iterator<Item = [f32; 4]>,
        p3: bool,
        force: bool,
    ) -> Result<Option<Self>> {
        let mut bytes = Vec::new();
        let mut opaque = true;
        let mut outside = force;
        for [r, g, b, a] in pixels {
            let rgb = if p3 {
                p3_to_extended([r, g, b])
            } else {
                [r, g, b]
            };
            opaque &= a == 1.;
            for v in rgb {
                let v = v * a;
                let unit = (v * 4096.).round();
                outside |= unit <= -103. || unit >= 4110.;
                let value = half::f16::from_f32(v);
                ensure!(value.is_finite(), "Invalid half float sample");
                bytes.extend(value.to_le_bytes());
            }
            ensure!(
                a.is_finite() && (0.0..=1.0).contains(&a),
                "Invalid wide alpha"
            );
            bytes.extend(half::f16::from_f32(a).to_le_bytes());
        }
        Ok(outside.then_some(Self { bytes, opaque }))
    }
}

impl Source<'_> {
    pub(super) fn encode_wide(
        &self,
        mut out: Vec<u8>,
        pixels: &[u8],
        opaque: bool,
        traits: super::Traits,
    ) -> Result<Vec<u8>> {
        let row = self.width as usize * 8;
        let stride = row.next_multiple_of(32);
        ensure!(
            pixels.len() == row * self.height as usize,
            "Invalid wide image dimensions"
        );
        if traits.shared
            && traits.icon == 0
            && !traits.lossless
            && self.width.max(self.height) <= 65535
            && pixels.len() <= 8 * 1024 * 1024
            // Mode 2 has sign-magnitude 16-bit residuals at 512 units per
            // channel. Preserve extreme HDR values in the lossless path.
            && pixels.chunks_exact(2).all(|p| half::f16::from_le_bytes([p[0],p[1]]).to_f32().abs()<=31.)
        {
            let halves: Vec<_> = pixels
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            let alpha: Vec<_> = halves
                .iter()
                .skip(3)
                .step_by(4)
                .map(|&v| (half::f16::from_bits(v).to_f32() * 255.).round() as u8)
                .collect();
            let start = out.len();
            out.extend(
                super::dmp2::encode16(
                    self.width as usize,
                    self.height as usize,
                    &halves,
                    &alpha,
                    opaque,
                )
                .map_err(anyhow::Error::msg)?,
            );
            set_length(&mut out, 180, start)?;
            return Ok(out);
        }
        let mut raw = vec![0; stride * self.height as usize];
        for (src, dst) in pixels.chunks_exact(row).zip(raw.chunks_exact_mut(stride)) {
            dst[..row].copy_from_slice(src);
        }
        let start = out.len();
        out.extend(b"MLEC");
        let flags = 2 * u32::from(opaque);
        if traits.icon != 0 && raw.len() >= 16384 {
            let count = ((raw.len() + 4096) / 8192).clamp(2, 3);
            let size = stride * (self.height as usize / count).max(1);
            words(&mut out, &[flags | 1, 4, raw.len().div_ceil(size) as u32]);
            for chunk in raw.chunks(size) {
                let compressed = super::lzfse::encode_stream(chunk);
                out.extend(b"KCBC");
                words(
                    &mut out,
                    &[0, 0, (chunk.len() / stride) as u32, compressed.len() as u32],
                );
                out.extend(compressed);
            }
        } else {
            words(&mut out, &[flags, 4, 0]);
            out.extend(super::lzfse::encode_stream(&raw));
            set_length(&mut out, start + 12, start + 16)?;
        }
        set_length(&mut out, 180, start)?;
        Ok(out)
    }
}

// Hayro converts ICC input to sRGB before rasterization. For a second
// rendering in Display P3, express each RGB profile in the renderer's
// coordinate system. Never change the preserved vector source.
#[derive(Default)]
pub struct PdfRasters {
    pub corrected: Option<Vec<u8>>,
    pub wide: Option<Vec<u8>>,
    pub mixed_rgb: bool,
}
pub fn pdf_rasters(data: &[u8]) -> Result<PdfRasters> {
    if !data.windows(9).any(|w| w == b"/ICCBased") {
        return Ok(PdfRasters::default());
    }
    let mut doc = lopdf::Document::load_mem(data)?;
    // Inline image abbreviations are valid user resource names in page
    // content. Hayro resolves them as built-ins before looking up resources.
    let mut renamed = false;
    for id in doc.get_pages().into_values() {
        let page = doc.get_object_mut(id)?.as_dict_mut()?;
        let Ok(spaces) = page
            .get_mut(b"Resources")
            .and_then(|r| r.as_dict_mut())
            .and_then(|r| r.get_mut(b"ColorSpace"))
            .and_then(|s| s.as_dict_mut())
        else {
            continue;
        };
        let mut aliases = std::collections::BTreeMap::new();
        for old in [b"G".as_slice(), b"RGB", b"CMYK", b"I"] {
            if let Some(value) = spaces.remove(old) {
                let mut key = [b"XActool".as_slice(), old].concat();
                while spaces.has(&key) {
                    key.push(b'_');
                }
                spaces.set(key.clone(), value);
                aliases.insert(old, key);
            }
        }
        if aliases.is_empty() {
            continue;
        }
        let mut content = lopdf::content::Content::decode_strict(&doc.get_page_content(id)?)?;
        for op in &mut content.operations {
            if matches!(op.operator.as_str(), "cs" | "CS")
                && let [lopdf::Object::Name(name)] = op.operands.as_mut_slice()
                && let Some(key) = aliases.get(name.as_slice())
            {
                name.clone_from(key);
            }
        }
        doc.change_page_content(id, content.encode()?)?;
        renamed = true;
    }
    let corrected = if renamed {
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes)?;
        Some(bytes)
    } else {
        None
    };
    let srgb = moxcms::ColorProfile::new_srgb();
    let p3 = moxcms::ColorProfile::new_display_p3();
    let mut wide = false;
    let mut first_rgb = None;
    let mut mixed_rgb = false;
    for object in doc.objects.values_mut() {
        let Ok(stream) = object.as_stream_mut() else {
            continue;
        };
        if stream.dict.get(b"N").and_then(|v| v.as_i64()).ok() != Some(3) {
            continue;
        }
        let bytes = stream.get_plain_content()?;
        if bytes.get(36..40) != Some(b"acsp") {
            continue;
        }
        let mut profile = moxcms::ColorProfile::new_from_slice(&bytes)?;
        if profile.color_space != moxcms::DataColorSpace::Rgb {
            continue;
        }
        let colors = [
            profile.red_colorant,
            profile.green_colorant,
            profile.blue_colorant,
        ];
        mixed_rgb |= *first_rgb.get_or_insert(colors) != colors;
        wide |= display_p3(&profile);
        let m = srgb
            .colorant_matrix()
            .mat_mul(profile.transform_matrix(&p3))
            .transpose();
        for (c, [x, y, z]) in [
            &mut profile.red_colorant,
            &mut profile.green_colorant,
            &mut profile.blue_colorant,
        ]
        .into_iter()
        .zip(m.v)
        {
            c.x = x;
            c.y = y;
            c.z = z;
        }
        stream.set_plain_content(profile.encode()?);
    }
    if !wide {
        return Ok(PdfRasters {
            corrected,
            wide: None,
            mixed_rgb,
        });
    }
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)?;
    Ok(PdfRasters {
        corrected,
        wide: Some(bytes),
        mixed_rgb,
    })
}

#[test]
fn p3_icon_rounds_alpha_before_half_float_storage() {
    let mut image = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 128]));
    let wide = Extended::convert_p3(&mut image).unwrap();
    assert_eq!(image.as_raw(), &[255, 0, 0, 128]);
    assert!(!wide.opaque);
    let channels = [2247., -466., -308., 2056.];
    assert_eq!(
        wide.bytes,
        channels
            .into_iter()
            .flat_map(|x| half::f16::from_f32(x / 4096.).to_le_bytes())
            .collect::<Vec<_>>()
    );
    image.put_pixel(0, 0, image::Rgba([255, 0, 0, 0]));
    assert!(Extended::convert_p3(&mut image).is_none());
}

const P3_MATRIX: [[i32; 3]; 3] = [[20070, -3686, 0], [-690, 17073, 0], [-322, -1288, 17993]];

// Measured output transfer tables and blue-noise offsets from rules_applecross.
// Each file starts with the byte count of the decoded little-endian samples.
fn table(bytes: &[u8]) -> Vec<u8> {
    let mut dst = Vec::new();
    lzfse_rust::decode_bytes(&bytes[4..], &mut dst).expect("embedded output table");
    assert_eq!(
        dst.len(),
        u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize
    );
    dst
}
fn transfer(bytes: &[u8]) -> Vec<f32> {
    table(bytes)
        .chunks_exact(4)
        .map(|p| f32::from_le_bytes(p.try_into().unwrap()))
        .collect()
}
// Adapted for xactool from rules_applecross ba79ad844cd1911e77a94601a31b891289156121 (Apache-2.0). See THIRD-PARTY.txt.
const fn f(bits: u32) -> f32 {
    f32::from_bits(bits)
}

/// Of `t`, a significand from √½ to √2 less one: below 0, then from it on.
const LOG2: [[f32; 7]; 2] = [
    [
        f(0x3fb8aa3b),
        f(0xbf38a9f3),
        f(0x3ef6559b),
        f(0xbeb66ff3),
        f(0x3ea80bd4),
        f(0xbd7a7ec7),
        f(0x3f126e04),
    ],
    [
        f(0x3fb8aa3b),
        f(0xbf38aa06),
        f(0x3ef62766),
        f(0xbeb7a5bf),
        f(0x3e8c16d1),
        f(0xbe383a67),
        f(0x3d8c36cf),
    ],
];
const EXP2: [f32; 6] = [
    f(0x3f317218),
    f(0x3e75fe20),
    f(0x3d634f9d),
    f(0x3c1e264e),
    f(0x3aa648ee),
    f(0x395a873d),
];

/// Of a positive, normal number.
fn log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let mut e = (bits >> 23) as i32 - 127;
    let mut m = f(bits & 0x007f_ffff | 0x3f80_0000);
    if m >= std::f32::consts::SQRT_2 {
        m /= 2.0;
        e += 1;
    }
    let t = m - 1.0;
    let u = t * t;
    let c = &LOG2[usize::from(t >= 0.0)];
    let even = c[6].mul_add(u, c[4]).mul_add(u, c[2]).mul_add(u, c[0]);
    let odd = c[5].mul_add(u, c[3]).mul_add(u, c[1]);
    odd.mul_add(t, even) * t + e as f32
}

/// Of a number whose power is normal.
fn exp2(p: f32) -> f32 {
    let i = p.floor();
    let t = p - i;
    let q = EXP2[..5]
        .iter()
        .rev()
        .fold(EXP2[5], |q, c| q.mul_add(t, *c));
    (q * t + 1.0) * f(((i as i32 + 127) as u32) << 23)
}

fn power(x: f32, g: f32) -> f32 {
    exp2(g * log2(x))
}

/// Linear light in sRGB's curve, negative light mirrored, above 1 going on.
pub fn encode(v: f32) -> f32 {
    let a = v.abs();
    let e = if a <= 0.0031308 {
        a * 12.92
    } else {
        power(a * f(0x3f918d1e), 1.0 / 2.4) - 0.055
    };
    e.copysign(v)
}

use std::sync::LazyLock;
fn sample8(v: u16, x: u32, y: u32) -> u8 {
    static OFFSETS: LazyLock<Vec<u8>> =
        LazyLock::new(|| table(include_bytes!("output-dither-127.bin")));
    let offset = i32::from(OFFSETS[((y % 127) * 127 + x % 127) as usize] as i8);
    ((i32::from(v) + 128 - offset) / 257).clamp(0, 255) as u8
}
fn p3_sample(rgb: [u16; 3]) -> ([f32; 3], [u16; 3]) {
    static LINEAR: LazyLock<Vec<f32>> =
        LazyLock::new(|| transfer(include_bytes!("output-p3-linear.bin")));
    static THRESHOLDS: LazyLock<Vec<f32>> =
        LazyLock::new(|| transfer(include_bytes!("output-srgb-thresholds.bin")));
    let matrix: [[f32; 3]; 3] = [
        [1.2250028, -0.22497553, -0.000027233185],
        [-0.042092215, 1.0420707, 0.00002146464],
        [-0.019624917, -0.07860995, 1.0982349],
    ];
    let [r, g, b] = rgb.map(|v| LINEAR[usize::from(v)]);
    let linear = matrix.map(|[u, v, w]| w.mul_add(b, u.mul_add(r, v * g)));
    (
        linear,
        linear.map(|c| THRESHOLDS[1..].partition_point(|t| *t <= c) as u16),
    )
}
pub(super) fn render_p3(buf: &[[u16; 4]], width: u32, pixels: &mut [u8]) -> Option<Extended> {
    let mut bytes = Vec::with_capacity(buf.len() * 8);
    let mut clipped = Vec::with_capacity(buf.len() * 4);
    let mut outside = false;
    let mut opaque = true;
    for (i, &[r, g, b, a]) in buf.iter().enumerate() {
        opaque &= a == 65535;
        let a32 = u32::from(a);
        let rgb =
            [r, g, b].map(|v| ((u32::from(v) * 65535 + a32 / 2) / a32.max(1)).min(65535) as u16);
        let (linear, codes) = p3_sample(rgb);
        let alpha = a as f32 / 65535.;
        let [r, g, b] = codes.map(|v| ((u32::from(v) * a32 + 32767) / 65535) as u16);
        clipped.extend([r, g, b, a].map(|v| sample8(v, i as u32 % width, i as u32 / width)));
        for v in linear {
            let v = encode(v) * alpha;
            outside |= v * 4096. <= -102.5 || v * 4096. >= 4109.5;
            bytes.extend(half::f16::from_f32(v).to_le_bytes())
        }
        bytes.extend(half::f16::from_f32(alpha).to_le_bytes());
    }
    if !outside {
        return None;
    }
    pixels.copy_from_slice(&clipped);
    Some(Extended { bytes, opaque })
}
fn dither(image: image::ImageBuffer<image::Rgba<u16>, Vec<u16>>, p3: bool) -> image::RgbaImage {
    image::RgbaImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let [r, g, b] = if p3 {
            p3_sample([r, g, b]).1
        } else {
            [r, g, b]
        };
        image::Rgba([r, g, b, a].map(|v| sample8(v, x, y)))
    })
}
// PNG gAMA is reciprocal gamma in hundred-thousandths. An explicit sRGB
// declaration takes precedence. Do not guess primaries for a custom cHRM.
fn gamma(data: &[u8]) -> Option<u32> {
    let mut chunks = data.get(8..)?;
    let mut value = None;
    while chunks.len() >= 12 {
        let n = u32::from_be_bytes(chunks[..4].try_into().ok()?) as usize;
        let body = chunks.get(8..8 + n)?;
        match &chunks[4..8] {
            b"sRGB" | b"cHRM" => return None,
            b"IDAT" => break,
            b"gAMA" => value = Some(u32::from_be_bytes(body.try_into().ok()?)),
            _ => {}
        }
        chunks = chunks.get(12 + n..)?;
    }
    let g = value?;
    if (45445..=45464).contains(&g) || !(20000..=200000).contains(&g) {
        return None;
    }
    Some((25600000 + g / 2) / g)
}

pub(crate) fn shared_png(data: &[u8]) -> Result<(image::RgbaImage, u32)> {
    use image::ImageDecoder;
    let mut decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(data))?;
    let (w, h) = decoder.dimensions();
    crate::assets::dimensions(w, h)?;
    let orientation = decoder.orientation()?.to_exif().into();
    let profile = decoder
        .icc_profile()?
        .map(|p| moxcms::ColorProfile::new_from_slice(&p))
        .transpose()?;
    let p3 = profile.as_ref().is_some_and(standard_p3);
    if decoder.color_type().has_color() {
        if data.get(24) == Some(&16) && (p3 || profile.is_none()) {
            let pixels = image::DynamicImage::from_decoder(decoder)?.into_rgba16();
            return Ok((dither(pixels, p3), orientation));
        }
        if data.get(24) == Some(&8)
            && let Some(p) = profile.as_ref()
            && srgb_curve(p)
        {
            let xyz = [p.red_colorant, p.green_colorant, p.blue_colorant]
                .map(|c| [c.x, c.y, c.z].map(|v| (v * 65536.).round() as i32));
            // D^-1 S with equal whites, in units of 2^-14 for the sRGB v4 profile.
            if xyz
                == [
                    [28579, 14582, 913],
                    [25236, 46981, 6364],
                    [9377, 3973, 46804],
                ]
                || p3
            {
                let mut pixels = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
                let matrix = if p3 {
                    P3_MATRIX
                } else {
                    [[16386, -3, 1], [0, 16384, 0], [0, 0, 16383]]
                };
                Extended::convert_profile(&mut pixels, matrix, false);
                return Ok((pixels, orientation));
            }
        }
        if profile.is_none()
            && data.get(24) != Some(&16)
            && let Some(g) = gamma(data)
        {
            let mut pixels = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
            let lut: [u8; 256] = std::array::from_fn(|i| {
                let x = i as f64 / 255.;
                let wide = ((257 * i + 8) >> 4) as f64 / 4096.;
                let linear = match g {
                    256 => x,
                    460 | 461 => x.powf(1.8).max(x / 16.),
                    561..=565 => wide.powf(2.2),
                    502 => x.powf(502. / 256.).max(x / 16.),
                    614 => wide.powf(2.4),
                    _ => wide.powf(f64::from(g) / 256.),
                };
                let k = (linear * 4096.).round() / 4096.;
                let encoded = if k <= 0.0031308 {
                    12.92 * k
                } else {
                    1.055 * k.powf(1. / 2.4) - 0.055
                };
                (((encoded * 4096.).round() as u32 * 255 + 2048) >> 12) as u8
            });
            for pixel in pixels.pixels_mut() {
                for c in &mut pixel.0[..3] {
                    *c = lut[*c as usize]
                }
            }
            return Ok((pixels, orientation));
        }
    }
    crate::assets::raster(decoder, Some(0))
}

/// Of linear green, red and blue.
pub type Matrix = [[f32; 3]; 3];

/// The curves of other spaces whose colours were measured on their way to
/// sRGB: sRGB's own, a gamma of 2.2, and one of 1.8 with a foot (also where a
/// profile says 461/256).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Curve {
    Srgb,
    Gamma22,
    Gamma18,
}

fn apply(m: &[[f32; 3]; 3], [r, g, b]: [f32; 3]) -> [f32; 3] {
    m.map(|c| b.mul_add(c[2], r.mul_add(c[1], g * c[0])))
}

fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v * (1.0 / 12.92)
    } else {
        power(
            v.mul_add((1.0 / 1.055f64) as f32, (0.055 / 1.055f64) as f32),
            2.4,
        )
    }
}

/// sRGB's and Display P3's colorants, by row.
const SRGB: [[i32; 3]; 3] = [
    [28578, 25241, 9376],
    [14581, 46981, 3972],
    [912, 6362, 46799],
];

/// From a space to another, by their colorants: the first's rows scaled so
/// that white stays white.
fn between(from: &[[i32; 3]; 3], to: &[[i32; 3]; 3]) -> Matrix {
    let [from, to] = [from, to].map(|m| m.map(|row| row.map(|v| f64::from(v) / 65536.0)));
    let inverse = invert(&to);
    let sum = |row: &[f64; 3]| row[0] + row[1] + row[2];
    let scaled: [[f64; 3]; 3] =
        std::array::from_fn(|r| from[r].map(|v| v * sum(&to[r]) / sum(&from[r])));
    let entry =
        |r: usize, c: usize| (0..3).map(|k| inverse[r][k] * scaled[k][c]).sum::<f64>() as f32;
    std::array::from_fn(|r| [entry(r, 1), entry(r, 0), entry(r, 2)])
}

/// The matrix to linear sRGB from a space of `colorants` (red's, green's and
/// blue's).
pub(super) fn to_srgb_from(colorants: &[[i32; 3]; 3]) -> Matrix {
    between(
        &std::array::from_fn(|r| std::array::from_fn(|c| colorants[c][r])),
        &SRGB,
    )
}

/// A colour of another space in sRGB, not clipped.
pub(super) fn convert(curve: Curve, to_srgb: &Matrix, c: [f32; 3]) -> [f32; 3] {
    let linear = c.map(|v| match curve {
        Curve::Srgb => decode(v),
        _ if v <= 0.0 => 0.0,
        Curve::Gamma22 => power(v, 2.2),
        Curve::Gamma18 if v <= 0.001 => v * 0.0625,
        Curve::Gamma18 => power(v, 1.8).max(v * 0.0625),
    });
    apply(to_srgb, linear).map(encode)
}

pub(super) fn invert(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [
        [e * i - f * h, c * h - b * i, b * f - c * e],
        [f * g - d * i, a * i - c * g, c * d - a * f],
        [d * h - e * g, b * g - a * h, a * e - b * d],
    ]
    .map(|row| row.map(|v| v / det))
}
