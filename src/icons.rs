use crate::{
    Args,
    assets::Asset,
    car::{Catalog, ICON, Source, Traits},
};
use anyhow::{Context, Result, ensure};
use image::{
    ImageEncoder, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

// The master is square. Integrate each source pixel's covered area in two
// separable passes, keeping premultiplied components until the last pass.
pub(crate) fn resize(master: &[[f32; 4]], size: usize) -> RgbaImage {
    let ratio = 1024.0 / size as f64;
    let weights: Vec<_> = (0..size)
        .map(|d| {
            let left = d as f64 * ratio;
            let right = left + ratio;
            (left as usize..(right.ceil() as usize).min(1024))
                .map(|s| (s, (right.min((s + 1) as f64) - left.max(s as f64))))
                .collect::<Vec<_>>()
        })
        .collect();
    let sample = |line: &[[f32; 4]], stride: usize, d: usize| {
        let mut acc = [0.0; 4];
        for &(s, weight) in &weights[d] {
            for (v, c) in acc.iter_mut().zip(line[s * stride]) {
                *v += f64::from(c) * weight;
            }
        }
        acc.map(|v| (v / ratio) as f32)
    };
    let mut rows = Vec::with_capacity(1024 * size);
    for row in master.as_chunks::<1024>().0 {
        for x in 0..size {
            rows.push(sample(row, 1, x));
        }
    }
    RgbaImage::from_fn(size as u32, size as u32, |x, y| {
        let [r, g, b, a] = sample(&rows[x as usize..], size, y as usize);
        let k = if a > 0.0 { 255.0 / a } else { 0.0 };
        image::Rgba([r * k, g * k, b * k, a].map(|v| v.round() as u8))
    })
}

pub(crate) fn premultiply(img: &RgbaImage) -> Vec<[f32; 4]> {
    img.pixels()
        .map(|p| {
            let [r, g, b, a] = p.0.map(f32::from);
            let k = a / 255.0;
            [r * k, g * k, b * k, a]
        })
        .collect()
}

#[derive(Default)]
pub struct Icons {
    pub files: BTreeMap<String, Vec<u8>>,
    names: [Vec<String>; 2],
    families: Vec<u16>,
    indices: BTreeMap<u16, u16>,
    shared: bool,
    bundle_only: bool,
    sizes: BTreeMap<(u16, u16), BTreeSet<(u16, u16)>>,
    pub has_store_icon: bool,
    pub flattened: Option<Vec<u8>>,
    flatten: bool,
    largest: u32,
    standalone: bool,
    compress: bool,
    cgbi: bool,
}
const PHONE: &[(u16, u16)] = &[
    (40, 2),
    (40, 3),
    (58, 2),
    (58, 3),
    (80, 2),
    (80, 3),
    (120, 2),
    (120, 3),
];
const PAD: &[(u16, u16)] = &[
    (40, 1),
    (40, 2),
    (58, 1),
    (58, 2),
    (80, 1),
    (80, 2),
    (152, 1),
    (152, 2),
    (167, 2),
];
impl Icons {
    pub fn compile(
        asset: &Asset,
        args: &Args,
        car: &mut Catalog,
        info: &mut Value,
    ) -> Result<Self> {
        let name = &asset.name;
        ensure!(
            !name.is_empty() && !name.contains(['/', '\\', ':']),
            "Invalid icon name {name}"
        );
        let mut out = Self {
            families: [("iphone", 1), ("ipad", 2)]
                .into_iter()
                .filter_map(|(family, id)| args.device(family).then_some(id))
                .collect(),
            shared: args.shared_sheets(),
            flatten: args.flattened_app_icon_path.is_some() && args.app_icon.as_ref() == Some(name),
            standalone: args.standalone_icon_behavior.as_deref() != Some("none"),
            cgbi: args.compress_pngs && args.platform == "iphoneos",
            compress: args.compress_pngs || args.optimization.as_deref() == Some("space"),
            ..Default::default()
        };
        let mut any = false;
        if asset.path.extension().is_some_and(|e| e == "icon") {
            let spec = crate::composer::load(&asset.path)?;
            for (appearance, mode) in [(0, "light"), (1, "dark"), (crate::car::TINTED, "tinted")] {
                if appearance != 0 && !crate::composer::specialized(&spec, mode) {
                    continue;
                }
                let img = crate::composer::render(
                    &asset.path,
                    &spec,
                    mode,
                    name,
                    appearance,
                    car,
                    false,
                )?;
                out.master(car, name, args, &img, appearance)?;
                out.emit(
                    car,
                    name,
                    1024.,
                    Traits {
                        scale: 1,
                        appearance,
                        ..Default::default()
                    },
                    IconSource {
                        img: &img,
                        original: None,
                        wide: None,
                        orientation: 1,
                    },
                )?;
            }
            any = true;
        }
        let multiple_sizes = asset
            .entries
            .iter()
            .any(|e| e.filename.is_some() && e.size.as_deref() != Some("1024x1024"));
        for entry in &asset.entries {
            let Some(file) = entry.filename.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let mut t = entry.traits()?;
            let (x, y) = entry
                .size
                .as_deref()
                .and_then(|s| s.split_once('x'))
                .context("Expected square icon size")?;
            let points = x.parse::<f64>()?;
            ensure!(
                points == y.parse::<f64>()? && points > 0.0 && points <= 1024.0,
                "Invalid icon size {x}x{y}"
            );
            let raw = crate::assets::read(&asset.path, file)?;
            let (img, orientation, wide) =
                decode_icon(&raw, out.shared && t.gamut == 0).with_context(|| file.to_owned())?;
            if t.device == 0 && points == 1024.0 && t.scale <= 1 {
                ensure!(
                    img.dimensions() == (1024, 1024),
                    "{file} must be 1024x1024 pixels"
                );
                if !multiple_sizes {
                    out.bundle_only = out.shared;
                    out.master(car, name, args, &img, t.appearance)?;
                    out.bundle_only = false;
                }
                t.scale = 1;
            } else {
                ensure!(t.scale != 0, "Missing scale for {file}");
                let px = (points * f64::from(t.scale)).round() as u32;
                if matches!(t.device, 1 | 2) && img.dimensions() != (px, px) {
                    continue;
                }
                ensure!(
                    img.dimensions() == (px, px),
                    "{file} must be {px}x{px} pixels"
                );
            }
            any |= t.appearance == 0;
            if out.shared && matches!(t.device, 0 | 1) && points == 60. && t.scale == 3 {
                out.emit(
                    car,
                    name,
                    90.,
                    Traits {
                        device: 1,
                        scale: 2,
                        subtype: 1792,
                        ..t
                    },
                    IconSource {
                        img: &img,
                        original: Some((file, raw.clone())),
                        wide: wide.as_ref(),
                        orientation,
                    },
                )?;
            }
            out.emit(
                car,
                name,
                points,
                t,
                IconSource {
                    img: &img,
                    original: Some((file, raw)),
                    wide: wide.as_ref(),
                    orientation,
                },
            )?;
        }
        ensure!(any, "No usable iOS icon in {name}");
        let ranks: BTreeMap<_, _> = out
            .indices
            .values()
            .enumerate()
            .map(|(i, &old)| (old, i as u16 + 1))
            .collect();
        if out.shared {
            car.rank_icons(name, &ranks);
        }
        for (&(device, subtype), sizes) in &out.sizes {
            let sorted = sizes
                .iter()
                .map(|&(i, h)| (if out.shared { ranks[&i] } else { i }, h))
                .collect();
            car.icon_sizes(name, device, subtype, &sorted)?;
        }
        let primary = args.app_icon.as_ref() == Some(name);
        if primary {
            info["CFBundleIconName"] = json!(name);
            let all: BTreeSet<_> = out.names.iter().flatten().collect();
            if !all.is_empty() {
                info["CFBundleIconFiles"] = json!(all);
            }
        }
        for (key, names) in ["CFBundleIcons", "CFBundleIcons~ipad"]
            .into_iter()
            .zip(&out.names)
        {
            if names.is_empty() && key.ends_with("ipad") {
                continue;
            }
            let group = &mut info[key];
            let value = json!({"CFBundleIconName":name,"CFBundleIconFiles":names});
            if primary {
                group["CFBundleIconName"] = json!(name);
                if !names.is_empty() {
                    group["CFBundlePrimaryIcon"] = value;
                }
            } else if !names.is_empty() {
                group["CFBundleAlternateIcons"][name] = value;
            }
        }
        Ok(out)
    }
    fn master(
        &mut self,
        car: &mut Catalog,
        name: &str,
        args: &Args,
        img: &RgbaImage,
        appearance: u16,
    ) -> Result<()> {
        let master = premultiply(img);
        let mut sizes = HashMap::new();
        for (family, device, specs) in [("iphone", 1, PHONE), ("ipad", 2, PAD)] {
            if !args.device(family) {
                continue;
            }
            for &(half_points, scale) in specs {
                if args.profile.is_some_and(|p| p.scale != scale) {
                    continue;
                }
                let px = usize::from(half_points * scale / 2);
                let scaled = sizes.entry(px).or_insert_with(|| resize(&master, px));
                let data = IconSource {
                    img: scaled,
                    original: None,
                    wide: None,
                    orientation: 1,
                };
                self.emit(
                    car,
                    name,
                    half_points as f64 / 2.0,
                    Traits {
                        device,
                        appearance,
                        scale,
                        ..Default::default()
                    },
                    data,
                )?;
            }
        }
        Ok(())
    }
    fn emit(
        &mut self,
        car: &mut Catalog,
        name: &str,
        points: f64,
        mut t: Traits,
        mut source: IconSource<'_>,
    ) -> Result<()> {
        let size = format!("{points}x{points}");
        let base = format!("{name}{size}");
        let suffix = if t.scale == 1 {
            String::new()
        } else {
            format!("@{}x", t.scale)
        };
        let dst = format!("{base}{suffix}.png");
        let generated = format!("{name}-{size}{suffix}.png");
        let file = source.original.as_ref().map_or(generated.as_str(), |v| v.0);
        let img = source.img;
        let half = (points * 2.) as u16;
        ensure!(
            half > 0 && f64::from(half) == points * 2.,
            "Invalid icon point size {points}"
        );
        if !self.bundle_only {
            let next = self.indices.len() + 1;
            t.icon = *self.indices.entry(half).or_insert(next as u16);
            ensure!(t.icon < 32, "Too many icon sizes");
            let src = Source {
                file,
                width: img.width(),
                height: img.height(),
                orientation: source.orientation,
            };
            let pack = self.shared
                && t.subtype == 0
                && t.gamut == 0
                && src.orientation == 1
                && t.scale != 0
                && source.original.is_some()
                && src.width.max(src.height) <= 1998
                && src.width * src.height <= 18050 * u32::from(t.scale);
            let mut bytes = if pack {
                None
            } else {
                Some(src.icon_bitmap(img, t, source.original.is_some(), &mut car.encoder)?)
            };
            let devices = if t.device == 0 {
                self.families.as_slice()
            } else {
                std::slice::from_ref(&t.device)
            };
            for (i, &device) in devices.iter().enumerate() {
                if let Some(wide) = source.wide {
                    car.wide_image(name, &src, Traits { device, ..t }, wide, false, pack)?;
                }
                self.sizes
                    .entry((device, t.subtype))
                    .or_default()
                    .insert((t.icon, half));
                if pack {
                    car.queue_image(name, &src, Traits { device, ..t }, img, false, None)?;
                    continue;
                }
                let payload = if i + 1 == devices.len() {
                    bytes.take().unwrap()
                } else {
                    bytes.as_ref().unwrap().clone()
                };
                car.add(name, Traits { device, ..t }, ICON, payload);
            }
        }
        if t.appearance != 0 || t.subtype != 0 {
            return Ok(());
        }
        self.has_store_icon |= img.dimensions() == (1024, 1024);
        if self.flatten && img.width() > self.largest {
            let mut png = Vec::new();
            PngEncoder::new(&mut png).write_image(
                img,
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )?;
            self.flattened = Some(png);
            self.largest = img.width();
        }
        if matches!(t.device, 1 | 2) {
            let names = &mut self.names[t.device as usize - 1];
            if !names.contains(&base) {
                names.push(base);
            }
        }
        if self.standalone
            && let std::collections::btree_map::Entry::Vacant(slot) = self.files.entry(dst)
        {
            let bytes = if self.cgbi {
                crate::cgbi::encode(img)?
            } else if !self.compress
                && let Some((_, raw)) = source.original.take()
            {
                raw
            } else {
                let mut buf = Vec::new();
                let level = if self.compress {
                    CompressionType::Best
                } else {
                    CompressionType::Fast
                };
                PngEncoder::new_with_quality(&mut buf, level, FilterType::default()).write_image(
                    img,
                    img.width(),
                    img.height(),
                    image::ExtendedColorType::Rgba8,
                )?;
                buf
            };
            slot.insert(bytes);
        }
        Ok(())
    }
}
fn decode_icon(
    raw: &[u8],
    shared: bool,
) -> Result<(RgbaImage, u32, Option<crate::car::wide::Extended>)> {
    use image::ImageDecoder;
    if shared && raw.get(24) == Some(&8) && raw.get(12..16) != Some(b"CgBI") {
        let mut decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(raw))?;
        if let Some(icc) = decoder.icc_profile()?
            && crate::car::wide::standard_p3(&moxcms::ColorProfile::new_from_slice(&icc)?)
        {
            let (w, h) = decoder.dimensions();
            crate::assets::dimensions(w, h)?;
            let orientation = decoder.orientation()?.to_exif().into();
            let mut img = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
            let wide = crate::car::wide::Extended::convert_p3(&mut img);
            return Ok((img, orientation, wide));
        }
    }
    let (img, orientation) = crate::assets::decode_raster(raw, "png", 0)?;
    let wide = if shared {
        crate::assets::png_extended(raw, false, false)?.map(|v| v.0)
    } else {
        None
    };
    Ok((img, orientation, wide))
}

struct IconSource<'a> {
    wide: Option<&'a crate::car::wide::Extended>,
    img: &'a RgbaImage,
    original: Option<(&'a str, Vec<u8>)>,
    orientation: u32,
}
