//! Source rectangles use a top-left origin. CSI stores y from the bottom.
use anyhow::{Context, Result, bail, ensure};
use image::RgbaImage;
use serde::Deserialize;
use serde_json::Value;

pub struct Geometry {
    pub layout: u32,
    pub slices: Vec<[u32; 4]>,
    pub insets: [u32; 4],
    pub alignment_size: [u32; 2],
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Insets {
    top: u32,
    left: u32,
    bottom: u32,
    right: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Resize {
    mode: String,
    center: Center,
    cap_insets: Insets,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Center {
    mode: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

fn axis(
    size: u32,
    start: u32,
    end: u32,
    center: Option<u32>,
    split: bool,
) -> Result<Vec<(u32, u32)>> {
    if !split {
        ensure!(
            start == 0 && end == 0 && center.is_none(),
            "Unexpected resizing values on the fixed axis"
        );
        return Ok(vec![(0, size)]);
    }
    let available = size
        .checked_sub(start)
        .and_then(|n| n.checked_sub(end))
        .context("Invalid resizing cap-insets")?;
    let span = center.unwrap_or(available);
    ensure!(span > 0 && span <= available, "Invalid resizing center");
    Ok(vec![(0, start), (start, span), (size - end, end)])
}

pub fn prepare(
    image: RgbaImage,
    resizing: Option<&Value>,
    alignment: Option<&Value>,
) -> Result<(RgbaImage, Option<Geometry>)> {
    if resizing.is_none() && alignment.is_none() {
        return Ok((image, None));
    }
    let (w, h) = image.dimensions();
    let (layout, cols, rows) = if let Some(spec) = resizing {
        let Resize {
            mode,
            center,
            cap_insets: c,
        } = Resize::deserialize(spec).context("Invalid resizing settings")?;
        let base = match mode.as_str() {
            "3-part-horizontal" => 20,
            "3-part-vertical" => 23,
            "9-part" => 30,
            _ => bail!("Unsupported resizing mode {mode}"),
        };
        let stretch = match center.mode.as_deref() {
            Some("stretch") => 1,
            None | Some("tile" | "fill") => 0,
            _ => bail!("Unknown resizing center mode"),
        };
        (
            base + stretch,
            axis(w, c.left, c.right, center.width, base != 23)?,
            axis(h, c.top, c.bottom, center.height, base != 20)?,
        )
    } else {
        (12, vec![(0, w)], vec![(0, h)])
    };
    let width = cols.iter().map(|c| c.1).sum::<u32>();
    let height = rows.iter().map(|r| r.1).sum::<u32>();
    let inset = alignment
        .map(Insets::deserialize)
        .transpose()
        .context("Invalid alignment-insets")?
        .unwrap_or_default();
    ensure!(
        u64::from(inset.left) + u64::from(inset.right) < u64::from(width)
            && u64::from(inset.top) + u64::from(inset.bottom) < u64::from(height),
        "Invalid alignment-insets for {width}x{height}"
    );
    let mut output = (width != w || height != h).then(|| RgbaImage::new(width, height));
    let mut slices = Vec::with_capacity(cols.len() * rows.len());
    let mut y = 0;
    for (sy, dy) in rows {
        let mut x = 0;
        for &(sx, dx) in &cols {
            if let Some(dst) = &mut output {
                for row in 0..dy {
                    let from = (((sy + row) * w + sx) * 4) as usize;
                    let to = (((y + row) * width + x) * 4) as usize;
                    let len = dx as usize * 4;
                    dst.as_mut()[to..to + len].copy_from_slice(&image.as_raw()[from..from + len]);
                }
            }
            slices.push([x, height - y - dy, dx, dy]);
            x += dx;
        }
        y += dy;
    }
    Ok((
        output.unwrap_or(image),
        Some(Geometry {
            layout,
            slices,
            insets: [inset.left, inset.top, inset.right, inset.bottom],
            alignment_size: [
                width - inset.left - inset.right,
                height - inset.top - inset.bottom,
            ],
        }),
    ))
}
