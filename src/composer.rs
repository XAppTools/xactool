//! Render each appearance of an Icon Composer package for iOS PNG slots.
use crate::assets::{dimensions, read, svg_tree};
use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use resvg::tiny_skia::{BlendMode, ColorU8, FilterQuality, Pixmap, PixmapPaint, Transform};
use serde_json::Value;
use std::path::Path;

fn color(input: &Value) -> Result<[f32; 4]> {
    let (space, values) = input
        .as_str()
        .and_then(|s| s.split_once(':'))
        .context("Invalid icon color")?;
    let values = values
        .split(',')
        .map(|s| s.trim().parse::<f32>())
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        values.iter().all(|v| v.is_finite()),
        "Invalid icon component"
    );
    let rgba = match (space, values.as_slice()) {
        ("extended-gray", [g, a]) => [*g, *g, *g, *a],
        ("srgb" | "extended-srgb", [r, g, b, a]) => [*r, *g, *b, *a],
        ("display-p3", [r, g, b, a]) => {
            // Display P3 and sRGB share a transfer curve and D65 white point.
            let [r, g, b] = [*r, *g, *b].map(|v| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            let [r, g, b] = [
                1.224745 * r - 0.224904 * g,
                -0.042058 * r + 1.042081 * g,
                -0.019642 * r - 0.078655 * g + 1.098537 * b,
            ]
            .map(|v| {
                if v <= 0.0031308 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
            });
            [r, g, b, *a]
        }
        _ => bail!("Unsupported icon color {input}"),
    };
    Ok(rgba.map(|c| c.clamp(0.0, 1.0)))
}

struct Fill {
    colors: [[f32; 4]; 2],
    axis: [f32; 4],
    automatic: bool,
}
fn fill(canvas: &mut Pixmap, spec: &Value, mask: bool) -> Result<Option<Fill>> {
    if spec.is_null() || spec == "none" || spec == "automatic" {
        return Ok(None);
    }
    let (top, bottom) = if let Some(colors) = spec["linear-gradient"].as_array() {
        ensure!(colors.len() == 2, "Expected two gradient stops");
        (color(&colors[0])?, color(&colors[1])?)
    } else if let Some(base) = spec.get("automatic-gradient") {
        let mut light = color(base)?;
        let original = light;
        for channel in &mut light[..3] {
            *channel += 0.25 * (1. - *channel);
        }
        (light, original)
    } else if spec == "system-light" {
        ([1.; 4], [0.925, 0.925, 0.925, 1.])
    } else if spec == "system-dark" {
        ([0.192, 0.192, 0.192, 1.], [0.078, 0.078, 0.078, 1.])
    } else {
        let c = color(&spec["solid"])?;
        (c, c)
    };
    let (x0, y0, dx, dy) = if let Some(axis) = spec.get("orientation") {
        let coord = |point: &str, key: &str| {
            axis[point][key]
                .as_f64()
                .map(|n| n as f32)
                .context("Invalid gradient axis")
        };
        let (x, y) = (coord("start", "x")?, coord("start", "y")?);
        (x, y, coord("stop", "x")? - x, coord("stop", "y")? - y)
    } else {
        (0.5, 0., 0., 1.)
    };
    let norm = dx * dx + dy * dy;
    ensure!(norm.is_finite() && norm > 0., "Empty gradient axis");
    let width = canvas.width() as usize;
    let height = canvas.height() as f32;
    for (y, row) in canvas.pixels_mut().chunks_exact_mut(width).enumerate() {
        let v = ((y as f32 + 0.5) / height - y0) * dy;
        for (x, pixel) in row.iter_mut().enumerate() {
            let t = ((((x as f32 + 0.5) / width as f32 - x0) * dx + v) / norm).clamp(0., 1.);
            let [r, g, b, a] =
                std::array::from_fn(|i| ((top[i] * (1. - t) + bottom[i] * t) * 255.).round() as u8);
            let alpha = if mask {
                ((u16::from(pixel.alpha()) * u16::from(a) + 127) / 255) as u8
            } else {
                a
            };
            *pixel = ColorU8::from_rgba(r, g, b, alpha).premultiply();
        }
    }
    Ok(Some(Fill {
        colors: [top, bottom],
        axis: [x0, y0, x0 + dx, y0 + dy],
        automatic: spec.get("automatic-gradient").is_some(),
    }))
}

#[derive(Clone, Copy)]
struct Placement {
    scale: f64,
    offset: [f64; 2],
}
impl Placement {
    fn read(settings: &Value) -> Result<Self> {
        let position = &settings["position"];
        let scale = position["scale"].as_f64().unwrap_or(1.);
        let offset = [0, 1].map(|i| position["translation-in-points"][i].as_f64().unwrap_or(0.));
        ensure!(
            scale > 0.
                && (scale as f32).is_finite()
                && offset.iter().all(|v| (*v as f32).is_finite()),
            "Invalid icon placement"
        );
        Ok(Self { scale, offset })
    }
    fn transform(self, art: &Pixmap) -> Result<Transform> {
        let [x, y] = [art.width(), art.height()].map(|n| f64::from(n) * -0.5);
        let x = x.mul_add(self.scale, 512. + self.offset[0]) as f32;
        let y = y.mul_add(self.scale, 512. + self.offset[1]) as f32;
        ensure!(x.is_finite() && y.is_finite(), "Invalid layer position");
        Ok(Transform::from_row(
            self.scale as f32,
            0.,
            0.,
            self.scale as f32,
            x,
            y,
        ))
    }
    fn frame(self, layer: Self, art: &Pixmap) -> Result<[u32; 4]> {
        let mut frame = [0; 4];
        for (i, size) in [art.width(), art.height()].into_iter().enumerate() {
            let size = f64::from(size);
            let center = self.scale.mul_add(layer.offset[i], 512. + self.offset[i]);
            let edge = (-size / 2.).mul_add(self.scale * layer.scale, center);
            let span = ((size * self.scale).mul_add(layer.scale, edge) - edge).round_ties_even();
            ensure!(
                edge.abs() < f64::from(i32::MAX) && (1.0..=f64::from(i32::MAX)).contains(&span),
                "Invalid icon frame"
            );
            frame[i] = edge.floor() as i32 as u32;
            frame[i + 2] = span as u32;
        }
        Ok(frame)
    }
}

fn draw(canvas: &mut Pixmap, art: &Pixmap, settings: &Value, placement: Placement) -> Result<()> {
    let transform = placement.transform(art)?;
    let opacity = settings["opacity"].as_f64().unwrap_or(1.) as f32;
    ensure!((0.0..=1.0).contains(&opacity), "Invalid icon opacity");
    let mode = settings["blend-mode"].as_str().unwrap_or("normal");
    let blend_mode = match mode {
        "normal" | "plus-darker" => BlendMode::SourceOver,
        "darken" => BlendMode::Darken,
        "multiply" => BlendMode::Multiply,
        "color-burn" => BlendMode::ColorBurn,
        "lighten" => BlendMode::Lighten,
        "screen" => BlendMode::Screen,
        "plus-lighter" => BlendMode::Plus,
        "color-dodge" => BlendMode::ColorDodge,
        "overlay" => BlendMode::Overlay,
        "soft-light" => BlendMode::SoftLight,
        "hard-light" => BlendMode::HardLight,
        mode => bail!("Unsupported icon blend mode {mode}"),
    };
    let paint = PixmapPaint {
        blend_mode,
        opacity,
        quality: FilterQuality::Bilinear,
    };
    if mode == "plus-darker" {
        let mut layer = Pixmap::new(canvas.width(), canvas.height()).unwrap();
        layer.draw_pixmap(0, 0, art.as_ref(), &paint, transform, None);
        // Linear burn in the overlap, source-over elsewhere. Both buffers are premultiplied.
        for (dst, src) in canvas
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(layer.data().as_chunks::<4>().0)
        {
            let (a, b) = (u32::from(src[3]), u32::from(dst[3]));
            for (d, s) in dst[..3].iter_mut().zip(src) {
                let (x, y) = (u32::from(*s), u32::from(*d));
                let overlap = (x * b + y * a).saturating_sub(a * b);
                *d = ((x * (255 - b) + y * (255 - a) + overlap + 127) / 255) as u8;
            }
            dst[3] = (a + ((255 - a) * b + 127) / 255) as u8;
        }
    } else {
        canvas.draw_pixmap(0, 0, art.as_ref(), &paint, transform, None);
    }
    Ok(())
}
fn artwork(path: &Path, name: &str) -> Result<(Pixmap, Option<Vec<u8>>)> {
    let data = read(path, name)?;
    if name.to_ascii_lowercase().ends_with(".svg") {
        let tree = svg_tree(&data)?;
        let size = tree.size().to_int_size();
        dimensions(size.width(), size.height())?;
        let mut art = Pixmap::new(size.width(), size.height()).context("Invalid SVG dimensions")?;
        resvg::render(&tree, Transform::default(), &mut art.as_mut());
        Ok((art, Some(data)))
    } else {
        let reader = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format()?;
        let (w, h) = reader.into_dimensions()?;
        dimensions(w, h)?;
        let img = image::load_from_memory(&data)?.into_rgba8();
        let mut art = Pixmap::new(w, h).context("Invalid image dimensions")?;
        for (pixel, p) in art.pixels_mut().iter_mut().zip(img.pixels()) {
            *pixel = ColorU8::from_rgba(p[0], p[1], p[2], p[3]).premultiply();
        }
        Ok((art, None))
    }
}
pub fn load(dir: &Path) -> Result<Value> {
    let spec: Value = serde_json::from_slice(&read(dir, "icon.json")?)?;
    if let Some(features) = spec.get("features") {
        for feature in features
            .as_array()
            .context("Expected an icon features array")?
        {
            ensure!(
                matches!(feature.as_str(), Some("specular-location" | "refractivity")),
                "Unsupported Icon Composer feature {feature}"
            );
        }
    }
    ensure!(
        spec.get("color-space-for-untagged-svg-colors")
            .is_none_or(|v| v == "display-p3"),
        "Unsupported icon SVG color space"
    );
    let path = dir.join("Assets");
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "Expected an Assets directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            path.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "Invalid icon Assets directory"
        );
    }
    Ok(spec)
}

pub fn specialized(value: &Value, mode: &str) -> bool {
    match value {
        Value::Array(values) => values.iter().any(|v| specialized(v, mode)),
        Value::Object(map) => {
            map.get("appearance").is_some_and(|a| a == mode)
                || map.values().any(|v| specialized(v, mode))
        }
        _ => false,
    }
}

fn resolve(value: &mut Value, mode: &str) -> Result<()> {
    match value {
        Value::Object(map) => {
            let keys: Vec<_> = map
                .keys()
                .filter(|k| k.ends_with("-specializations"))
                .cloned()
                .collect();
            for key in keys {
                let values = map.remove(&key).unwrap();
                let list = values
                    .as_array()
                    .context("Expected appearance specializations")?;
                let item = list
                    .iter()
                    .find(|i| i["appearance"] == mode)
                    .or_else(|| list.iter().find(|i| i["appearance"].is_null()));
                if let Some(item) = item {
                    let property = key.trim_end_matches("-specializations");
                    let selected = item.get("value").context("Missing specialization value")?;
                    if selected.is_null() {
                        map.remove(property);
                    } else {
                        map.insert(property.into(), selected.clone());
                    }
                }
            }
            for v in map.values_mut() {
                resolve(v, mode)?;
            }
        }
        Value::Array(values) => {
            for v in values {
                resolve(v, mode)?;
            }
        }
        _ => {}
    }
    Ok(())
}

const S: usize = 1026;
fn distance_passes(distance: &mut [f32]) {
    for reverse in [false, true] {
        let step = if reverse { -1isize } else { 1 };
        for n in 0..1024 * 1024 {
            let i = if reverse { 1024 * 1024 - 1 - n } else { n };
            let k = (i / 1024 + 1) * S + i % 1024 + 1;
            if distance[k] == 0. {
                continue;
            }
            let prev = k.wrapping_add_signed(-step * S as isize);
            let near = distance[prev].min(distance[k.wrapping_add_signed(-step)]) + 1.;
            let diag = distance[prev - 1].min(distance[prev + 1]) + std::f32::consts::SQRT_2;
            distance[k] = distance[k].min(near).min(diag);
        }
    }
}

// Flatten explicit glass settings for PNG fallbacks. Keep the original layer
// artwork in the CAR so CoreUI can light it independently at runtime.
fn glass(
    canvas: &Pixmap,
    layer: &mut Pixmap,
    mask: &Pixmap,
    parent: Placement,
    link: &crate::car::layers::Link,
) -> Result<()> {
    ensure!(
        (0.0..=1.).contains(&link.blur)
            && (0.0..=1.).contains(&link.translucency)
            && (-1.0..=1.).contains(&link.refraction)
            && (0.0..=1.).contains(&link.depth),
        "Invalid glass material range"
    );
    let transform = parent.transform(layer)?;
    let blur = if link.blur > 0. {
        let image = RgbaImage::from_raw(1024, 1024, canvas.data().to_vec()).unwrap();
        Some(image::imageops::fast_blur(&image, 64. * link.blur))
    } else {
        None
    };
    let backdrop = blur
        .as_ref()
        .map_or(canvas.data(), |image| image.as_raw().as_slice());
    // Chamfer distance to the silhouette. Use a one-pixel transparent border.

    let mut distance = vec![0f32; S * S];
    let (mut top, mut bottom) = (1024usize, 0usize);
    for (i, p) in mask.data().chunks_exact(4).enumerate() {
        if p[3] != 0 {
            top = top.min(i / 1024);
            bottom = bottom.max(i / 1024 + 1);
            distance[(i / 1024 + 1) * S + i % 1024 + 1] = if p[3] == 255 {
                f32::INFINITY
            } else {
                f32::from(p[3]) / 255.
            };
        }
    }
    if top >= bottom {
        return Ok(());
    }
    distance_passes(&mut distance);
    // The outside setting moves the dark edge onto the backdrop. Keep
    // the bright edge inside. Pad with the maximum reach to avoid a frame.
    let outside = link.specular != 0 && link.placement == 2;
    if outside {
        let mut exterior = vec![5f32; S * S];
        for (i, p) in mask.data().chunks_exact(4).enumerate() {
            if p[3] != 0 {
                exterior[(i / 1024 + 1) * S + i % 1024 + 1] = 0.;
            }
        }
        distance_passes(&mut exterior);
        for (d, e) in distance.iter_mut().zip(exterior) {
            *d -= e;
        }
    }
    let bevel = 12.8 + 243.2 * link.depth;
    for (i, p) in layer.data_mut().chunks_exact_mut(4).enumerate() {
        let coverage = mask.data()[4 * i + 3];
        let (x, y) = (i % 1024, i / 1024);
        let k = (y + 1) * S + x + 1;
        let d = distance[k];
        if coverage == 0 || p[3] == 0 {
            if outside && p[3] == 0 && d > -5. {
                let dx = distance[k + 1] - distance[k - 1];
                let dy = distance[k + S] - distance[k - S];
                let dark = 0.2 * 0.9 * dx.abs() / dx.hypot(dy).max(1.) * ((5. + d) / 4.).min(1.);
                p[3] = (255. * dark).round() as u8;
            }
            continue;
        }
        let dx = distance[k + 1] - distance[k - 1];
        let dy = distance[k + S] - distance[k - S];
        let len = dx.hypot(dy).max(1.);
        let (nx, ny) = (dx / len, dy / len);
        let u = (1. - d / bevel).clamp(0., 1.);
        let bend = if d >= 0.2 * 1024. {
            0.
        } else {
            640. * link.refraction * (1. - (1. - u * u).sqrt())
        };
        // Sample pixel centers in the transformed group, keeping fractional offsets.
        let axis = |pixel: usize, normal: f32, offset: f32| {
            let coord = ((pixel as f32 + 0.5 + normal * bend) * transform.sx + offset - 0.5)
                .clamp(0., 1023.);
            let low = coord as usize;
            (low, (low + 1).min(1023), coord.fract())
        };
        let (x0, x1, tx) = axis(x, nx, transform.tx);
        let (y0, y1, ty) = axis(y, ny, transform.ty);
        let sample = |c: usize| {
            let row = |r: usize| {
                let value = |col: usize| f32::from(backdrop[4 * (r * 1024 + col) + c]);
                value(x0) * (1. - tx) + value(x1) * tx
            };
            row(y0) * (1. - ty) + row(y1) * ty
        };
        let bg_alpha = sample(3);
        let alpha = f32::from(p[3]);
        let amount = (f32::from(coverage) / alpha).min(1.);
        let t = link.translucency * ((y - top) as f32 + 0.5) / (bottom - top) as f32;
        let mix = t * t * (3. - 2. * t) * amount * bg_alpha / 255.;
        let rim = if link.specular != 0 {
            let edge = (1. - (d - 1.).max(0.) / 4.).max(0.);
            let halo = (1. - d / 16.).max(0.);
            let dark = if outside { 0. } else { 0.2 * nx.abs() };
            amount * ((0.5 * ny.abs() - dark) * edge + 0.08 * halo * ny.abs())
        } else {
            0.
        };
        for c in 0..3 {
            let bg = sample(c) * alpha / bg_alpha.max(1.);
            let base = f32::from(p[c]) * (1. - mix) + bg * mix;
            let light = if rim > 0. { alpha - base } else { base };
            p[c] = (base + light * rim).round().clamp(0., alpha) as u8;
        }
    }
    Ok(())
}

pub fn render(
    dir: &Path,
    source: &Value,
    mode: &str,
    icon: &str,
    appearance: u16,
    car: &mut crate::car::Catalog,
) -> Result<RgbaImage> {
    let path = dir.join("Assets");
    let mut spec = source.clone();
    resolve(&mut spec, mode)?;
    let mut canvas = Pixmap::new(1024, 1024).unwrap();
    let mut groups = Vec::new();
    let appearance = if appearance == 0 { 4 } else { appearance };
    if let Some(bg) = fill(&mut canvas, &spec["fill"], false)? {
        groups.push(car.background(
            &format!("{icon}_Assets/{mode}-background"),
            bg.colors,
            bg.axis,
            bg.automatic,
        )?);
    }
    let svg_space = if spec["color-space-for-untagged-svg-colors"] == "display-p3" {
        3
    } else {
        0
    };
    let mut count = 0;
    for (index, group) in spec["groups"]
        .as_array_mut()
        .context("Missing icon groups")?
        .iter_mut()
        .enumerate()
    {
        let mut layers = Vec::new();
        let hidden = group["hidden"] == true;
        if hidden {
            // Preserve the group and its child links across appearances.
            group["opacity"] = Value::from(0.);
            for layer in group["layers"]
                .as_array_mut()
                .context("Missing icon layers")?
            {
                layer
                    .as_object_mut()
                    .context("Expected an icon layer")?
                    .insert("glass".into(), Value::Bool(false));
            }
        }
        let mut layer_group = Pixmap::new(1024, 1024).unwrap();
        let parent = Placement::read(group)?;
        let mut glass_mask = (!hidden
            && ["translucency", "blur-material", "refractivity", "specular"]
                .iter()
                .any(|k| group.get(k).is_some()))
        .then(|| Pixmap::new(1024, 1024).unwrap());
        for layer in group["layers"].as_array().context("Missing icon layers")? {
            if layer["hidden"] == true {
                continue;
            }
            let name = layer["image-name"].as_str().context("Missing image-name")?;
            let (mut art, mut svg) = artwork(&path, name).with_context(|| name.to_owned())?;
            if fill(&mut art, &layer["fill"], true)?.is_some() {
                svg = None;
            }
            let local = Placement::read(layer)?;
            draw(&mut layer_group, &art, layer, local)?;
            if let Some(mask) = glass_mask.as_mut() {
                if layer["glass"] == false {
                    let paint = PixmapPaint {
                        blend_mode: BlendMode::DestinationOut,
                        opacity: layer["opacity"].as_f64().unwrap_or(1.) as f32,
                        ..Default::default()
                    };
                    mask.draw_pixmap(0, 0, art.as_ref(), &paint, local.transform(&art)?, None);
                } else {
                    draw(mask, &art, layer, local)?;
                }
            }
            let frame = parent.frame(local, &art).with_context(|| name.to_owned())?;
            layers.push(car.layer(
                &format!("{icon}_Assets/{mode}-{count}"),
                art,
                svg.as_deref().map(|bytes| (bytes, svg_space)),
                frame,
                layer,
            )?);
            count += 1;
        }
        if layers.is_empty() {
            continue;
        }
        groups.push(car.layers(
            &format!("{icon}/Group-{index}"),
            appearance,
            Some(group),
            &layers,
        )?);
        if hidden {
            continue;
        }
        if let Some(mask) = glass_mask {
            glass(
                &canvas,
                &mut layer_group,
                &mask,
                parent,
                groups.last().unwrap(),
            )?;
        }
        let shadow = &group["shadow"];
        if let Some(kind) = shadow["kind"].as_str().filter(|k| *k != "none") {
            ensure!(
                matches!(kind, "neutral" | "layer-color" | "automatic"),
                "Unsupported shadow {kind}"
            );
            let opacity = shadow["opacity"]
                .as_f64()
                .context("Missing shadow opacity")?;
            ensure!((0.0..=1.0).contains(&opacity), "Invalid shadow opacity");
            let mut shade = layer_group.clone();
            for p in shade.data_mut().as_chunks_mut::<4>().0 {
                if kind != "layer-color" {
                    p[..3].fill(0);
                }
                for c in p {
                    *c = (f64::from(*c) * opacity).round() as u8;
                }
            }
            let image = RgbaImage::from_raw(1024, 1024, shade.take()).unwrap();
            let blurred = image::imageops::blur(&image, 12.);
            let mut shade = Pixmap::new(1024, 1024).unwrap();
            shade.data_mut()[16 * 4096..].copy_from_slice(&blurred.as_raw()[..1008 * 4096]);
            draw(
                &mut shade,
                &layer_group,
                &Value::Null,
                Placement::read(&Value::Null)?,
            )?;
            layer_group = shade;
        }
        draw(&mut canvas, &layer_group, group, parent)?;
    }
    ensure!(count > 0, "Icon has no visible layers");
    car.layers(icon, appearance, None, &groups)?;
    RgbaImage::from_raw(1024, 1024, canvas.take_demultiplied()).context("Invalid icon canvas")
}
