//! CoreUI texture descriptions link to separate Metal mipmap renditions.
use super::{Catalog, IMAGE, Source, Traits, set_length, words};
use crate::assets;
use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

enum Level {
    Byte(RgbaImage),
    Float(image::Rgba32FImage),
}

type Axis = Vec<Vec<(usize, f64)>>;

fn desktop_weights(
    input: usize,
    output: usize,
    p: usize,
    mut visit: impl FnMut(usize, f64),
) -> f64 {
    if input == output {
        visit(p, 1.);
        return 1.;
    }
    // The Apple desktop captures match a five-lobe Lanczos filter with
    // clamped edges, sampling the center of each destination pixel.
    let scale = input as f64 / output as f64;
    let radius = 5. * scale;
    let sinc = |x: f64| {
        if x == 0. {
            1.
        } else {
            let p = std::f64::consts::PI * x;
            p.sin() / p
        }
    };
    let center = (p as f64 + 0.5) * scale - 0.5;
    let mut previous = 0;
    let mut total = 0.;
    let mut sum = 0.;
    for i in (center - radius).ceil() as isize..=(center + radius).floor() as isize {
        let distance = (i as f64 - center) / scale;
        let weight = sinc(distance) * sinc(distance / 5.);
        let sample = i.clamp(0, input as isize - 1) as usize;
        if sample != previous {
            if total != 0. {
                visit(previous, total);
            }
            previous = sample;
            total = 0.;
        }
        total += weight;
        sum += weight;
    }
    if total != 0. {
        visit(previous, total);
    }
    sum
}

fn desktop_axis(input: usize, output: usize) -> Axis {
    (0..output)
        .map(|p| {
            let mut weights = Vec::new();
            let sum = desktop_weights(input, output, p, |sample, weight| {
                weights.push((sample, weight))
            });
            for (_, weight) in &mut weights {
                *weight /= sum;
            }
            weights
        })
        .collect()
}

fn srgb_decode(value: f64) -> f64 {
    if value.abs() <= 0.04045 {
        value / 12.92
    } else {
        value.signum() * ((value.abs() + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_encode(value: f64) -> f64 {
    if value.abs() <= 0.0031308 {
        12.92 * value
    } else {
        value.signum() * (1.055 * value.abs().powf(1. / 2.4) - 0.055)
    }
}

fn desktop_channel(
    input: (usize, usize),
    output: (usize, usize),
    transpose: bool,
    horizontal: &Axis,
    intermediate: &mut [f32],
    read: impl Fn(usize) -> f64,
    mut write: impl FnMut(usize, f64),
) {
    if input == output {
        for i in 0..input.0 * input.1 {
            write(i, read(i));
        }
        return;
    }
    let width = horizontal.len();
    let (source_height, destination_height) = if transpose {
        (input.0, output.0)
    } else {
        (input.1, output.1)
    };
    let index = |x: usize, y: usize, row_width: usize| {
        if transpose {
            x * row_width + y
        } else {
            y * row_width + x
        }
    };
    // Reuse a single monochrome intermediate for each channel instead of
    // allocating a full floating RGBA image at the input dimensions. Cache
    // coefficients on the smaller axis and stream the other axis, even for
    // extremely narrow textures with an unusually large other dimension.
    for (y, row) in intermediate.chunks_exact_mut(width).enumerate() {
        for (destination, weights) in row.iter_mut().zip(horizontal) {
            *destination = weights
                .iter()
                .map(|&(x, weight)| read(index(x, y, input.0)) * weight)
                .sum::<f64>() as f32;
        }
    }
    let mut row = vec![0f64; width];
    for y in 0..destination_height {
        row.fill(0.);
        let sum = desktop_weights(source_height, destination_height, y, |iy, weight| {
            for (value, &sample) in row
                .iter_mut()
                .zip(&intermediate[iy * width..(iy + 1) * width])
            {
                *value += f64::from(sample) * weight;
            }
        });
        for (x, value) in row.iter().enumerate() {
            write(index(x, y, output.0), value / sum);
        }
    }
}

impl Level {
    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Byte(p) => p.dimensions(),
            Self::Float(p) => p.dimensions(),
        }
    }
    fn opaque(&self) -> bool {
        match self {
            Self::Byte(p) => p.pixels().all(|px| px[3] == 255),
            Self::Float(p) => p.pixels().all(|px| px[3] == 1.),
        }
    }
    fn smaller(&self, w: u32, h: u32) -> Self {
        use image::imageops::{FilterType, resize};
        match self {
            Self::Byte(p) => Self::Byte(resize(p, w, h, FilterType::Triangle)),
            Self::Float(p) => Self::Float(resize(p, w, h, FilterType::Triangle)),
        }
    }

    fn desktop_level(&self, w: u32, h: u32, interpretation: u32, format: u32) -> Self {
        let (input_w, input_h) = self.dimensions();
        let input = (input_w as usize, input_h as usize);
        let output = (w as usize, h as usize);
        let transpose = (h, input_h) < (w, input_w);
        let horizontal = if transpose {
            desktop_axis(input.1, output.1)
        } else {
            desktop_axis(input.0, output.0)
        };
        let source_height = if transpose { input.0 } else { input.1 };
        let mut intermediate = if (input_w, input_h) == (w, h) {
            Vec::new()
        } else {
            vec![0f32; horizontal.len() * source_height]
        };
        let colors = interpretation != 0;
        let premultiplied = interpretation == 2;
        let srgb = matches!(format, 71 | 186 | 194 | 555);
        let truncate = srgb || (colors && matches!(format, 10 | 30));
        match self {
            Self::Byte(image) => {
                let linear: [f64; 256] =
                    std::array::from_fn(|value| srgb_decode(value as f64 / 255.));
                let mut out = RgbaImage::new(w, h);
                for channel in 0..4 {
                    desktop_channel(
                        input,
                        output,
                        transpose,
                        &horizontal,
                        &mut intermediate,
                        |p| {
                            let value = image.as_raw()[4 * p + channel];
                            if !colors {
                                return f64::from(value);
                            }
                            let alpha = f64::from(image.as_raw()[4 * p + 3]) / 255.;
                            if channel == 3 {
                                alpha
                            } else {
                                linear[value as usize] * if premultiplied { alpha } else { 1. }
                            }
                        },
                        |p, value| {
                            let value = if colors {
                                // CoreUI filters straight alpha and linear-light
                                // color, premultiplies in linear space for color
                                // textures, and applies the output transfer to
                                // all four color components before quantization.
                                let value = if srgb { srgb_encode(value) } else { value };
                                255. * value
                            } else {
                                value
                            };
                            let value = if truncate {
                                (value + 1e-10).floor()
                            } else {
                                value.round()
                            };
                            out.as_mut()[4 * p + channel] = value.clamp(0., 255.) as u8;
                        },
                    );
                }
                Self::Byte(out)
            }
            Self::Float(image) => {
                let mut out = image::Rgba32FImage::new(w, h);
                for channel in 0..4 {
                    desktop_channel(
                        input,
                        output,
                        transpose,
                        &horizontal,
                        &mut intermediate,
                        |p| {
                            let value = f64::from(image.as_raw()[4 * p + channel]);
                            if !colors || channel == 3 {
                                return value;
                            }
                            let alpha = f64::from(image.as_raw()[4 * p + 3]);
                            srgb_decode(value) * if premultiplied { alpha } else { 1. }
                        },
                        |p, value| {
                            out.as_mut()[4 * p + channel] = if colors && srgb {
                                srgb_encode(value)
                            } else {
                                value
                            } as f32;
                        },
                    );
                }
                Self::Float(out)
            }
        }
    }
    fn read(raw: &[u8], float: bool, interpretation: u32, flip: bool, mac: bool) -> Result<Self> {
        use image::imageops::flip_vertical_in_place;
        use std::io::Cursor;
        let colors = interpretation != 0;
        if float {
            let (mut pixels, orientation) = match image::guess_format(raw).ok() {
                _ if raw.get(4..8) == Some(b"ftyp") => {
                    let options = assets::texture_options(raw)?;
                    let image = if colors {
                        heifer::decode_srgb_with_options(raw, &options)?
                    } else {
                        heifer::decode_with_options(raw, &options)?
                    };
                    assets::dimensions(image.width, image.height)?;
                    ensure!(
                        (1..=16).contains(&image.bit_depth),
                        "Invalid HEIF bit depth"
                    );
                    let max = ((1u32 << image.bit_depth) - 1) as f32;
                    let samples = image.data.into_iter().map(|v| f32::from(v) / max).collect();
                    (
                        image::Rgba32FImage::from_raw(image.width, image.height, samples)
                            .context("Invalid HEIF mipmap")?,
                        1,
                    )
                }
                Some(image::ImageFormat::Png) if raw.get(12..16) == Some(b"CgBI") => (
                    image::DynamicImage::ImageRgba8(crate::cgbi::decode(raw)?).into_rgba32f(),
                    1,
                ),
                Some(image::ImageFormat::Png) => assets::float_raster(
                    image::codecs::png::PngDecoder::new(Cursor::new(raw))?,
                    colors,
                    false,
                )?,
                Some(image::ImageFormat::Tiff) => assets::float_raster(
                    image::codecs::tiff::TiffDecoder::new(Cursor::new(raw))?,
                    colors,
                    false,
                )?,
                _ => (
                    image::DynamicImage::ImageRgba8(assets::texture_image(raw, colors)?)
                        .into_rgba32f(),
                    1,
                ),
            };
            ensure!(
                orientation == 1,
                "Normalize the orientation of the texture source"
            );
            if flip {
                flip_vertical_in_place(&mut pixels);
            }
            if interpretation == 2 && !mac {
                for pixel in pixels.pixels_mut() {
                    let a = pixel[3];
                    for c in &mut pixel.0[..3] {
                        *c *= a;
                    }
                }
            }
            Ok(Self::Float(pixels))
        } else {
            let mut pixels = assets::texture_image(raw, colors)?;
            if flip {
                flip_vertical_in_place(&mut pixels);
            }
            if interpretation == 2 && !mac {
                for pixel in pixels.pixels_mut() {
                    let a = u16::from(pixel[3]);
                    for c in &mut pixel.0[..3] {
                        *c = ((u16::from(*c) * a + 127) / 255) as u8;
                    }
                }
            }
            Ok(Self::Byte(pixels))
        }
    }
}

impl Catalog {
    pub fn texture(
        &mut self,
        name: &str,
        variants: &[(Traits, Vec<PathBuf>, Option<&str>)],
        properties: &Value,
        profile: Option<crate::device::Profile>,
        mac: bool,
    ) -> Result<()> {
        ensure!(
            !self.assets.contains_key(name),
            "Duplicate texture name {name}"
        );
        // ASTC starts at Apple GPU family 2. Family 1 needs RGBA8.
        let selected = match profile.map(|p| p.graphics) {
            Some(0) => bail!("Metal textures require a Metal-capable device"),
            Some(gpu) => Some(gpu),
            None => None,
        };
        let interpretation = match properties.get("interpretation").and_then(Value::as_str) {
            None | Some("colors") => 2,
            Some("non-premultiplied-colors") => 1,
            Some("data") => 0,
            Some(other) => bail!("Unsupported texture interpretation {other}"),
        };
        let flip = match properties.get("origin").and_then(Value::as_str) {
            None => mac,
            Some("bottom-left") => false,
            Some("top-left") => true,
            Some(other) => bail!("Unsupported texture origin {other}"),
        };
        let id = self.register(name, 0).1;
        for (i, (slot, folders, requested)) in variants.iter().enumerate() {
            // Slots are sorted by idiom, memory, then minimum graphics class.
            // Stop the fallback track before the next explicit GPU variant.
            let explicit = match *requested {
                None => None,
                Some(name) => Some(match name {
                    "r-8-unorm" => 10,
                    "rg-8-unorm" => 30,
                    "rgba-8-unorm" => 70,
                    "rgba-8-unorm-sRGB" => 71,
                    "r-16-float" => 25,
                    "rg-16-float" => 65,
                    "rgba-16-float" => 115,
                    "rbg-10-extended-range-sRGB" | "rgb-10-extended-range-sRGB" => 555,
                    "astc-4x4" => 204,
                    "astc-4x4-sRGB" => 186,
                    "astc-8x8" => 212,
                    "astc-8x8-sRGB" => 194,
                    other => bail!("Unsupported texture pixel-format {other}"),
                }),
            };
            let read = |folder: &Path, file: &str| {
                Level::read(
                    &assets::read(folder, file)?,
                    matches!(explicit, Some(25 | 65 | 115 | 555)),
                    interpretation,
                    flip,
                    mac,
                )
                .with_context(|| file.to_owned())
            };
            let format_for = |gpu| {
                explicit.unwrap_or(match (gpu >= 2, interpretation == 0) {
                    (false, true) => 70,
                    (false, false) => 71,
                    (true, true) => 204,
                    (true, false) => 186,
                })
            };
            let first = slot.graphics;
            let last = variants
                .get(i + 1)
                .filter(|(next, ..)| next.device == slot.device && next.memory == slot.memory)
                .map_or(first.max(2), |(next, ..)| {
                    first.max(2).min(next.graphics - 1)
                });
            let tracks = if mac {
                0..=0
            } else if let Some(gpu) = selected {
                let key = first.max(gpu.min(2));
                key..=key
            } else {
                first..=last
            };
            if matches!(explicit, Some(186 | 194 | 204 | 212)) {
                ensure!(
                    selected != Some(1),
                    "ASTC requires Apple GPU family 2 or later"
                );
            }
            let mut images = Vec::new();
            let mut levels = Vec::new();
            let mut ends = Vec::new();
            for folder in folders {
                let doc = assets::contents(folder)?;
                let mut files = BTreeMap::new();
                for level in doc["levels"].as_array().context("Missing mipmap levels")? {
                    let key = level["mipmap-level"]
                        .as_str()
                        .context("Missing mipmap-level")?;
                    let n = if key == "base" {
                        0
                    } else {
                        let v = key
                            .strip_prefix("mipmap-level-")
                            .context("Invalid mipmap-level")?
                            .parse::<u16>()?;
                        ensure!((1..=16).contains(&v), "Invalid mipmap-level {key}");
                        v
                    };
                    ensure!(
                        matches!(level["idiom"].as_str(), None | Some("universal"))
                            && matches!(
                                level["display-gamut"].as_str(),
                                None | Some("sRGB" | "srgb")
                            ),
                        "Unsupported mipmap variant"
                    );
                    let file = level["filename"]
                        .as_str()
                        .context("Missing mipmap filename")?;
                    ensure!(
                        files.insert(n, file.to_owned()).is_none(),
                        "Duplicate mipmap level {key}"
                    );
                }
                let base = files.get(&0).context("Missing base mipmap")?;
                let image = read(folder, base)?;
                let (w, h) = image.dimensions();
                let max = w.max(h).ilog2() as u16;
                let last = *files.last_key_value().unwrap().0;
                let end = match doc["properties"]["level-mode"].as_str() {
                    None | Some("all") => max,
                    Some("fixed") => last,
                    Some("none") => 0,
                    Some(other) => bail!("Unknown mipmap level-mode {other}"),
                };
                ensure!(
                    last <= end && end <= max,
                    "Mipmap levels exceed the base size or level-mode"
                );
                ensure!(folders.len() == 1 || w == h, "Cube faces must be square");
                images.push(image);
                levels.push(files);
                ends.push(end);
            }
            let (w, h) = images[0].dimensions();
            let end = ends[0];
            ensure!(
                images.iter().all(|i| i.dimensions() == (w, h)) && ends.iter().all(|&e| e == end),
                "Cube faces must have the same size and level count"
            );
            let opaque = images.iter().all(Level::opaque);
            let texture_type = if folders.len() == 6 { 5 } else { 1 };

            let source = Source {
                file: name,
                width: w,
                height: h,
                orientation: 1,
            };
            for graphics in tracks.clone() {
                let format = format_for(graphics);
                let mut csi = source.header(0, 0, b"BGRA", 1, 1007, None);
                words(&mut csi, &[1014, 12, 0, interpretation, u32::from(opaque)]);
                set_length(&mut csi, 168, 184)?;
                let start = csi.len();
                csi.extend(b"RTXT");
                words(
                    &mut csi,
                    &[0, format, 1, 1, texture_type | (u32::from(end + 1) << 16)],
                );
                for index in 0..=end {
                    let pairs = [
                        (1u16, 41),
                        (2, IMAGE),
                        (9, index),
                        (12, 1),
                        (15, slot.device),
                        (17, id),
                        (22, slot.memory),
                        (23, graphics),
                    ];
                    let len = pairs.iter().filter(|p| p.1 != 0).count() as u32;
                    words(&mut csi, &[4 * (len + 1), 0]);
                    for (attr, value) in pairs {
                        if value != 0 {
                            csi.extend(attr.to_le_bytes());
                            csi.extend(value.to_le_bytes());
                        }
                    }
                    words(&mut csi, &[0]);
                }
                set_length(&mut csi, 180, start)?;
                self.add(
                    name,
                    Traits {
                        graphics,
                        scale: 1,
                        ..*slot
                    },
                    0,
                    csi,
                );
            }
            for index in 0..=end {
                let (width, height) = ((w >> index).max(1), (h >> index).max(1));
                if index > 0 {
                    for ((image, files), folder) in images.iter_mut().zip(&levels).zip(folders) {
                        if let Some(file) = files.get(&index) {
                            *image = read(folder, file)?;
                            ensure!(
                                image.dimensions() == (width, height),
                                "Expected mipmap level {index} to be {width}x{height}"
                            );
                        } else if !mac {
                            *image = image.smaller(width, height);
                        }
                    }
                }
                // Desktop generation starts from the nearest supplied mip,
                // avoiding accumulated resampling and quantization errors.
                // Keep its original straight source values for later levels.
                let generated = mac.then(|| {
                    let format = format_for(0);
                    images
                        .iter()
                        .map(|image| {
                            if interpretation != 0 || image.dimensions() != (width, height) {
                                Some(image.desktop_level(width, height, interpretation, format))
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>()
                });
                let current = images
                    .iter()
                    .enumerate()
                    .map(|(i, image)| {
                        generated
                            .as_ref()
                            .and_then(|levels| levels[i].as_ref())
                            .unwrap_or(image)
                    })
                    .collect::<Vec<_>>();
                let file = if mac {
                    levels[0].range(..=index).next_back().unwrap().1
                } else {
                    levels[0].get(&index).unwrap_or(&levels[0][&0])
                };
                let source = Source {
                    file,
                    width,
                    height,
                    orientation: 1,
                };
                let traits = Traits {
                    scale: 1,
                    icon: index,
                    ..*slot
                };
                let mut cached = None;
                for graphics in tracks.clone() {
                    let format = format_for(graphics);
                    let data = if graphics == *tracks.end() {
                        if let Some((_, data)) = cached.take_if(|(f, _)| *f == format) {
                            data
                        } else {
                            self.level(&source, &current, format)?
                        }
                    } else {
                        if cached.as_ref().is_none_or(|(f, _)| *f != format) {
                            cached = Some((format, self.level(&source, &current, format)?));
                        }
                        cached.as_ref().unwrap().1.clone()
                    };
                    self.add(name, Traits { graphics, ..traits }, IMAGE, data);
                }
            }
        }
        Ok(())
    }

    fn level(&mut self, source: &Source, images: &[&Level], format: u32) -> Result<Vec<u8>> {
        let mut out = source.header(0, 100, b"BGRA", 0, 1008, None);
        // CSI stores N+1 offsets relative to the end of the resource list.
        let count = images.len();
        out[172..176].copy_from_slice(&(count as u32).to_le_bytes());
        out.splice(184..184, std::iter::repeat_n(0, 4 * (count - 1)));
        let metadata = 176 + 4 * (count + 1);
        let stride = match format {
            10 => source.width,
            25 | 30 => source.width * 2,
            115 => source.width * 8,
            186 | 204 => source.width.div_ceil(4) * 16,
            194 | 212 => source.width.div_ceil(8) * 16,
            _ => source.width * 4,
        };
        words(&mut out, &[1007, 4, stride]);
        set_length(&mut out, 168, metadata)?;
        let payload = out.len();
        let mut blocks = Vec::new();
        for (i, image) in images.iter().enumerate() {
            blocks.clear();
            let data: &[u8] = match (format, image) {
                (186 | 204 | 194 | 212, Level::Byte(image)) => {
                    let footprint = if matches!(format, 194 | 212) {
                        Footprint::Smallest
                    } else {
                        Footprint::Best
                    };
                    astc(
                        &mut blocks,
                        image,
                        source.width,
                        source.height,
                        footprint,
                        false,
                    );
                    &blocks
                }
                (10 | 30, Level::Byte(image)) => {
                    for p in image.pixels() {
                        blocks.extend_from_slice(&p.0[..if format == 10 { 1 } else { 2 }]);
                    }
                    &blocks
                }
                (25 | 65 | 115, Level::Float(image)) => {
                    let channels = if format == 25 {
                        1
                    } else if format == 65 {
                        2
                    } else {
                        4
                    };
                    for p in image.pixels() {
                        for &v in &p.0[..channels] {
                            blocks.extend(half::f16::from_f32(v).to_le_bytes());
                        }
                    }
                    &blocks
                }
                (555, Level::Float(image)) => {
                    for p in image.pixels() {
                        // Metal BGR10_XR_sRGB maps [0,1] to codes [384,894].
                        let xr = |v: f32| (384. + 510. * v).round().clamp(0., 1023.) as u32;
                        blocks
                            .extend((xr(p[2]) | (xr(p[1]) << 10) | (xr(p[0]) << 20)).to_le_bytes());
                    }
                    &blocks
                }
                (70 | 71, Level::Byte(image)) => image.as_raw(),
                _ => bail!("Invalid Metal pixel format {format}"),
            };
            let start = out.len();
            out.extend(b"MLEC");
            if source.width * source.height < 1024 {
                words(&mut out, &[0, 0, data.len().try_into()?]);
                out.extend(data);
            } else {
                words(&mut out, &[0, 4, 0]);
                self.encoder.encode_bytes(data, &mut out)?;
                set_length(&mut out, start + 12, start + 16)?;
            }
            set_length(&mut out, 180 + 4 * i, payload)?;
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Footprint {
    Best = 4,
    Smallest = 8,
}

// CoreUI bitmap encoding 7 wraps an ASTC file. Metal mip levels instead
// contain just the blocks. See blacktop/ipsw pkg/car/texture/texture.go.
pub(super) fn image_payload(
    mut out: Vec<u8>,
    rgba: &[u8],
    w: u32,
    h: u32,
    footprint: Footprint,
    encoder: &mut lzfse_rust::LzfseEncoder,
) -> Result<Vec<u8>> {
    ensure!(
        w < 1 << 24 && h < 1 << 24 && rgba.len() == w as usize * h as usize * 4,
        "Invalid ASTC image dimensions"
    );
    let side = footprint as u8;
    let mut file = vec![0x13, 0xab, 0xa1, 0x5c, side, side, 1];
    for dimension in [w, h, 1] {
        file.extend(&dimension.to_le_bytes()[..3]);
    }
    let opaque = rgba.chunks_exact(4).all(|p| p[3] == 255);
    astc(&mut file, rgba, w, h, footprint, !opaque);
    let mut compressed = Vec::new();
    encoder.encode_bytes(&file, &mut compressed)?;
    let pack = compressed.len() < file.len();
    let stored = if pack { &compressed } else { &file };
    let start = out.len();
    out.extend(b"MLEC");
    words(
        &mut out,
        &[
            u32::from(opaque) * 2,
            7,
            (stored.len() + 12).try_into()?,
            u32::from(pack),
            stored.len().try_into()?,
            file.len().try_into()?,
        ],
    );
    out.extend(stored);
    set_length(&mut out, 180, start)?;
    Ok(out)
}

// One ASTC partition, direct RGBA endpoints and a 4x4 grid of two-bit weights.
// Choose a diameter of the texel cloud, then minimize reconstruction error.
fn astc(out: &mut Vec<u8>, image: &[u8], w: u32, h: u32, footprint: Footprint, premultiply: bool) {
    let side = footprint as u32;
    out.reserve((w.div_ceil(side) * h.div_ceil(side) * 16) as usize);
    let distance = |a: [u8; 4], b: [u8; 4]| {
        (0..4)
            .map(|c| u32::from(a[c].abs_diff(b[c])).pow(2))
            .sum::<u32>()
    };
    for y in (0..h).step_by(side as usize) {
        for x in (0..w).step_by(side as usize) {
            let texels: [[u8; 4]; 16] = std::array::from_fn(|i| {
                let step = side / 4;
                let left = x + i as u32 % 4 * step;
                let top = y + i as u32 / 4 * step;
                let mut sum = [0u32; 4];
                for dy in 0..step {
                    for dx in 0..step {
                        let offset =
                            (((top + dy).min(h - 1) * w + (left + dx).min(w - 1)) * 4) as usize;
                        let p = &image[offset..offset + 4];
                        for c in 0..4 {
                            let value = u32::from(p[c]);
                            sum[c] += if premultiply && c < 3 {
                                (value * u32::from(p[3]) + 127) / 255
                            } else {
                                value
                            };
                        }
                    }
                }
                let n = step * step;
                sum.map(|v| ((v + n / 2) / n) as u8)
            });
            let farthest = |p| *texels.iter().max_by_key(|&&q| distance(p, q)).unwrap();
            let mut a = farthest(texels[0]);
            let mut b = farthest(a);
            let light = |p: [u8; 4]| p[..3].iter().copied().map(u16::from).sum::<u16>();
            if light(a) > light(b) {
                std::mem::swap(&mut a, &mut b);
            }
            let mut block = 0x42u128 | (12 << 13);
            for c in 0..4 {
                let pair = u16::from_le_bytes([a[c], b[c]]);
                block |= u128::from(pair) << (17 + 16 * c);
            }
            let palette = [0u16, 21, 43, 64].map(|w| {
                std::array::from_fn(|c| {
                    ((u16::from(a[c]) * (64 - w) + u16::from(b[c]) * w + 32) / 64) as u8
                })
            });
            for (i, p) in texels.into_iter().enumerate() {
                let k = (0..4).min_by_key(|&j| distance(p, palette[j])).unwrap();
                block |= (k as u128).reverse_bits() >> (2 * i);
            }
            out.extend(block.to_le_bytes());
        }
    }
}
