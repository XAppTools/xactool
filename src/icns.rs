//! Desktop icon containers. Representation identifiers follow the ICNS icon
//! types, and point sizes follow Apple's documented iconset conventions.
use crate::{
    Args, Outputs,
    assets::{self, Asset},
    car::{Catalog, ICON, Source, Traits},
    composer,
    icons::{premultiply, resize},
};
use anyhow::{Context, Result, ensure};
use image::{ImageEncoder, ImageFormat, RgbaImage, codecs::png::PngEncoder};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const SLOTS: [(u32, u16, &[u8; 4]); 10] = [
    (16, 1, b"ic04"),
    (16, 2, b"ic11"),
    (32, 1, b"ic05"),
    (32, 2, b"ic12"),
    (128, 1, b"ic07"),
    (128, 2, b"ic13"),
    (256, 1, b"ic08"),
    (256, 2, b"ic14"),
    (512, 1, b"ic09"),
    (512, 2, b"ic10"),
];

struct Representation {
    filename: String,
    png: Vec<u8>,
    raster: RgbaImage,
}

fn png(raster: &RgbaImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(
        raster.as_raw(),
        raster.width(),
        raster.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(bytes)
}

fn argb(raster: &RgbaImage) -> Vec<u8> {
    // macOS reads the small 1x ICNS slots as four straight-alpha RLE
    // planes. PNG payloads in icp4/icp5 can be interpreted as raw pixels.
    let mut out = b"ARGB".to_vec();
    for channel in [3, 0, 1, 2] {
        let plane = raster
            .pixels()
            .map(|pixel| pixel[channel])
            .collect::<Vec<_>>();
        let mut i = 0;
        while i < plane.len() {
            let run = plane[i..]
                .iter()
                .take(130)
                .take_while(|&&value| value == plane[i])
                .count();
            if run >= 3 {
                out.extend([(run + 125) as u8, plane[i]]);
                i += run;
            } else {
                let limit = (i + 128).min(plane.len());
                let end = (i + 1..limit)
                    .find(|&p| {
                        plane
                            .get(p..p + 3)
                            .is_some_and(|s| s[0] == s[1] && s[1] == s[2])
                    })
                    .unwrap_or(limit);
                out.push((end - i - 1) as u8);
                out.extend_from_slice(&plane[i..end]);
                i = end;
            }
        }
    }
    out
}

fn composer_master(asset: &Asset, car: &mut Catalog) -> Result<Representation> {
    let spec = composer::load(&asset.path)?;
    let squares = &spec["supported-platforms"]["squares"];
    ensure!(
        squares == "shared"
            || squares
                .as_array()
                .is_some_and(|platforms| platforms.iter().any(|p| p == "macOS")),
        "Icon Composer package does not declare macOS or shared square artwork"
    );
    let artwork = composer::render(&asset.path, &spec, "light", &asset.name, 0, car, true)?;
    let raster = desktop_preview(&artwork);
    for (mode, appearance) in [("dark", 1), ("tinted", crate::car::TINTED)] {
        if composer::specialized(&spec, mode) {
            composer::render(&asset.path, &spec, mode, &asset.name, appearance, car, true)?;
        }
    }
    Ok(Representation {
        filename: format!("{}-1024x1024.png", asset.name),
        png: png(&raster)?,
        raster,
    })
}

fn desktop_preview(artwork: &RgbaImage) -> RgbaImage {
    // The Apple desktop fallback preview places the icon body inside an
    // approximately 824-point rounded square on a transparent 1024 canvas.
    // These dimensions follow the captured icon silhouette. Leave the
    // original full-size artwork in the layered CAR records.
    const SIZE: u32 = 1024;
    const BODY: u32 = 824;
    const INSET: u32 = (SIZE - BODY) / 2;
    const RADIUS: f32 = 184.;
    let artwork = resize(&premultiply(artwork), BODY as usize);
    let mut mask = image::GrayImage::new(SIZE, SIZE);
    for y in 0..BODY {
        for x in 0..BODY {
            let edge = |p: u32| p.min(BODY - 1 - p) as f32 + 0.5;
            let dx = (RADIUS - edge(x)).max(0.);
            let dy = (RADIUS - edge(y)).max(0.);
            let coverage = (RADIUS + 0.5 - dx.hypot(dy)).clamp(0., 1.);
            mask[(x + INSET, y + INSET)] = image::Luma([(coverage * 255.).round() as u8]);
        }
    }
    // Approximate the softly offset shadow observed in the reference preview.
    let shadow = image::imageops::fast_blur(&mask, 12.);
    let mut preview = RgbaImage::from_fn(SIZE, SIZE, |x, y| {
        let alpha = if y >= 8 { shadow[(x, y - 8)][0] } else { 0 };
        image::Rgba([0, 0, 0, (f32::from(alpha) * 0.18).round() as u8])
    });
    for (x, y, pixel) in artwork.enumerate_pixels() {
        let mut foreground = *pixel;
        let position = (x + INSET, y + INSET);
        foreground[3] =
            ((u16::from(foreground[3]) * u16::from(mask[position][0]) + 127) / 255) as u8;
        use image::Pixel;
        preview[position].blend(&foreground);
    }
    preview
}

pub fn compile(
    asset: &Asset,
    args: &Args,
    car: &mut Catalog,
    dir: &Path,
    outputs: &mut Outputs,
    info: &mut Value,
) -> Result<()> {
    let name = &asset.name;
    ensure!(
        !name.is_empty() && !name.contains(['/', '\\', ':']),
        "Invalid icon name {name}"
    );
    let composer_icon = asset.path.extension().is_some_and(|e| e == "icon");
    let catalog_icon = composer_icon || asset.path.extension().is_some_and(|e| e == "appiconset");
    let standalone = args.standalone_icon_behavior.as_deref() != Some("none");
    ensure!(
        standalone || catalog_icon,
        "A standalone iconset requires ICNS output"
    );
    ensure!(
        args.flattened_app_icon_path.is_none(),
        "Flattened desktop icon output is unsupported"
    );
    let mut images: BTreeMap<_, (u8, Representation)> = BTreeMap::new();
    let mut master = if composer_icon {
        Some(composer_master(asset, car)?)
    } else {
        None
    };
    for entry in &asset.entries {
        let Some(file) = entry.filename.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let traits = entry.traits()?;
        ensure!(
            traits.appearance == 0,
            "Unsupported desktop icon appearance for {file}"
        );
        let (width, height) = entry
            .size
            .as_deref()
            .and_then(|s| s.split_once('x'))
            .context("Expected a desktop icon size")?;
        let points = width.parse::<u32>()?;
        ensure!(
            points == height.parse::<u32>()?,
            "Expected square icon size for {file}"
        );
        let is_master = catalog_icon && points == 1024 && traits.scale <= 1;
        let scale = traits.scale.max(1);
        ensure!(
            is_master
                || SLOTS
                    .iter()
                    .any(|&(p, s, _)| p == points && s == traits.scale),
            "Unsupported desktop icon representation {points}x{points} @{}x for {file}",
            traits.scale
        );
        let size = points * u32::from(scale);
        let raw = assets::read(&asset.path, file)?;
        // Validate the actual PNG and keep its bytes for PNG-capable ICNS slots.
        ensure!(
            image::guess_format(&raw)? == ImageFormat::Png,
            "{file} must be a PNG"
        );
        let (raster, orientation) = assets::decode_raster(&raw, "png", 0)?;
        ensure!(
            raster.dimensions() == (size, size) && orientation == 1,
            "{file} must be an unrotated {size}x{size} PNG"
        );
        let representation = Representation {
            filename: file.into(),
            png: raw,
            raster,
        };
        if is_master {
            ensure!(
                master.replace(representation).is_none(),
                "Duplicate desktop icon master in {name}"
            );
            continue;
        }
        let key = (points, scale);
        let priority = u8::from(entry.idiom.as_deref() == Some("mac"));
        if let Some((old, _)) = images.get(&key) {
            ensure!(
                *old != priority,
                "Duplicate desktop icon representation {points}x{points} @{scale}x"
            );
            if *old > priority {
                continue;
            }
        }
        images.insert(key, (priority, representation));
    }
    if let Some(master) = master {
        let premultiplied = premultiply(&master.raster);
        let mut generated = BTreeMap::new();
        for (points, scale, _) in SLOTS {
            if let std::collections::btree_map::Entry::Vacant(slot) = images.entry((points, scale))
            {
                let size = points * u32::from(scale);
                let (raster, png) = if size == 1024 {
                    (master.raster.clone(), master.png.clone())
                } else if let Some((raster, png)) = generated.get(&size) {
                    (RgbaImage::clone(raster), Vec::clone(png))
                } else {
                    let raster = resize(&premultiplied, size as usize);
                    let png = png(&raster)?;
                    generated.insert(size, (raster.clone(), png.clone()));
                    (raster, png)
                };
                slot.insert((
                    0,
                    Representation {
                        filename: format!("{name}-{points}x{points}@{scale}x.png"),
                        png,
                        raster,
                    },
                ));
            }
        }
    }
    ensure!(!images.is_empty(), "No usable desktop icon in {name}");
    if catalog_icon {
        let mut sizes = BTreeSet::new();
        let mut index = 0;
        let mut previous = 0;
        // Apple-generated layered desktop icons use seven fallback point
        // sizes and a distinct 1024-point representation in the CAR.
        let render_slots = if composer_icon {
            vec![
                ((16, 2), (16, 2)),
                ((32, 2), (32, 2)),
                ((64, 2), (128, 1)),
                ((128, 2), (128, 2)),
                ((256, 2), (256, 2)),
                ((512, 2), (512, 2)),
                ((1024, 1), (512, 2)),
            ]
        } else {
            images.keys().map(|&key| (key, key)).collect()
        };
        for ((points, scale), source_key) in render_slots {
            let (_, image) = &images[&source_key];
            if previous != points {
                index += 1;
                previous = points;
            }
            sizes.insert((index, points as u16 * 2));
            let traits = Traits {
                scale,
                icon: index,
                ..Default::default()
            };
            let source = Source {
                file: &image.filename,
                width: image.raster.width(),
                height: image.raster.height(),
                orientation: 1,
            };
            // Apple desktop references address icon renditions with the
            // Dimension2 index and universal idiom. Keep whole BGRA images.
            let bytes = source.icon_bitmap(&image.raster, traits, false, &mut car.encoder)?;
            car.add(name, traits, ICON, bytes);
        }
        car.icon_sizes(name, 0, 0, &sizes)?;
    }
    let primary = args.app_icon.as_ref() == Some(name);
    if primary && catalog_icon {
        info["CFBundleIconName"] = json!(name);
    }
    if !standalone {
        return Ok(());
    }
    let mut data = b"icns\0\0\0\0".to_vec();
    for (points, scale, kind) in SLOTS {
        if let Some((_, image)) = images.remove(&(points, scale)) {
            let payload = if matches!(kind, b"ic04" | b"ic05") {
                argb(&image.raster)
            } else {
                image.png
            };
            data.extend_from_slice(kind);
            data.extend(u32::try_from(payload.len() + 8)?.to_be_bytes());
            data.extend(payload);
        }
    }
    let length = u32::try_from(data.len())?;
    data[4..8].copy_from_slice(&length.to_be_bytes());
    let filename = format!("{name}.icns");
    ensure!(
        outputs.insert(dir.join(&filename), data).is_none(),
        "Duplicate desktop icon file {filename}"
    );
    if primary {
        info["CFBundleIconFile"] = json!(if catalog_icon {
            name.as_str()
        } else {
            filename.as_str()
        });
    }
    Ok(())
}
