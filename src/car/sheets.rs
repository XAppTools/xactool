//! Explicit CoreUI sprite sheets and their internal link records.
use super::{Catalog, IMAGE, Source, Traits, layers, set_length, words};
use crate::atlas::Page;
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

pub(super) const ATLAS: u16 = 127;

impl Source<'_> {
    fn sheet_link(
        &self,
        data: &mut Vec<u8>,
        x: u32,
        y: u32,
        layout: u16,
        key: &[u8],
    ) -> Result<()> {
        let (w, h) = (self.width, self.height);
        let tail = data.split_off(184);
        words(
            data,
            &[1001, 20, 1, 0, 0, w, h, 1003, 28, 1, 0, 0, 0, 0, w, h],
        );
        words(data, &[1010, 30 + key.len() as u32]);
        data.extend(b"KLNI");
        words(data, &[0, x, y, w, h]);
        data.extend(layout.to_le_bytes());
        words(data, &[key.len() as u32]);
        data.extend(key);
        data.extend(tail);
        set_length(data, 168, 184)?;
        Ok(())
    }
}

pub(super) struct GlyphImage {
    pub(super) name: String,
    pub(super) file: String,
    pub(super) traits: Traits,
    pub(super) pix: resvg::tiny_skia::Pixmap,
    pub(super) id: u16,
}

impl Catalog {
    pub(super) fn pack_glyphs(&mut self) -> Result<()> {
        for (scale, mut images) in std::mem::take(&mut self.glyph_pages) {
            images.sort_by_key(|g| {
                (
                    std::cmp::Reverse(g.pix.width() * g.pix.height()),
                    g.traits.icon,
                    g.id,
                )
            });
            let mut first = 0;
            let mut page = 0usize;
            while first < images.len() {
                let mut width = 0;
                let mut height = 0;
                let mut positions = Vec::new();
                let mut area = 0;
                // Growing binary tree, visiting the right child before the bottom child.
                let mut free = Vec::<[u32; 4]>::new();
                for glyph in &images[first..] {
                    let (w, h) = (glyph.pix.width() + 2, glyph.pix.height() + 2);
                    let mut branch = 0;
                    let [x, y, a, b] =
                        if let Some(i) = free.iter().position(|&[_, _, a, b]| a >= w && b >= h) {
                            branch = i;
                            free.remove(i)
                        } else if width == 0 {
                            width = w;
                            height = h;
                            [0, 0, w, h]
                        } else if h <= height
                            && width + w <= 2000
                            && (w > width || height + h > 2000 || width < height + h)
                        {
                            let x = width;
                            width += w;
                            [x, 0, w, height]
                        } else if w <= width && height + h <= 2000 {
                            // Growing down keeps the previous root on the right.
                            branch = free.len();
                            let y = height;
                            height += h;
                            [0, y, width, h]
                        } else {
                            break;
                        };
                    if b > h {
                        free.insert(branch, [x, y + h, a, b - h]);
                    }
                    if a > w {
                        free.insert(branch, [x + w, y, a - w, h]);
                    }
                    positions.push((x + 2, y + 2));
                    area += glyph.pix.width() * glyph.pix.height();
                    if area >= 18050 * u32::from(scale) {
                        break;
                    }
                }
                ensure!(!positions.is_empty(), "Glyph exceeds sheet limit");
                let t = Traits {
                    scale,
                    page: page.try_into()?,
                    ..Default::default()
                };
                let mut key = t.key(0, 9, IMAGE);
                key[super::ATTRS.iter().position(|&a| a == 25).unwrap()] = 5;
                let mut tokens = Vec::new();
                for (attr, value) in [(1u16, 9), (2, IMAGE), (8, t.page), (12, scale), (25, 5)] {
                    if value != 0 {
                        tokens.extend(attr.to_le_bytes());
                        tokens.extend(value.to_le_bytes());
                    }
                }
                words(&mut tokens, &[0]);
                width = (width + 1).next_multiple_of(2);
                height = (height + 1).next_multiple_of(2);
                let mut pixels = vec![0u8; (width * height * 4) as usize];
                let end = first + positions.len();
                for (glyph, (x, y)) in images[first..end].iter().zip(positions) {
                    let (w, h) = (glyph.pix.width(), glyph.pix.height());
                    for j in 0..h + 2 {
                        for i in 0..w + 2 {
                            let src = 4 * ((j.clamp(1, h) - 1) * w + i.clamp(1, w) - 1) as usize;
                            // Convert the rectangle origin to bottom-up sheet coordinates.
                            // The glyph scanlines within that rectangle keep their order.
                            let row = height - y - h - 1 + j;
                            let dst = 4 * (row * width + x + i - 1) as usize;
                            pixels[dst..dst + 4].copy_from_slice(&glyph.pix.data()[src..src + 4]);
                        }
                    }
                    let src = Source {
                        file: &glyph.file,
                        width: w,
                        height: h,
                        orientation: 1,
                    };
                    let mut data = src.header(4, 100 * u32::from(scale), b" 8AG", 2, 1003, None);
                    src.sheet_link(&mut data, x, y, 0, &tokens)?;
                    self.add(&glyph.name, glyph.traits, IMAGE, data);
                }
                let file = format!("ZZZZPackedAsset-{scale}.0.1-gamut0");
                let src = Source {
                    file: &file,
                    width,
                    height,
                    orientation: 1,
                };
                let mut header = src.header(0, 100 * u32::from(scale), b" 8AG", 2, 1004, None);
                let tail = header.split_off(184);
                words(&mut header, &[1001, 20, 1, 0, 0, 0, 0]);
                header.extend(tail);
                set_length(&mut header, 168, 184)?;
                let data = src.encode_bitmap(header, &pixels, t, true, &mut self.encoder)?;
                self.records.push((key, data));
                first = end;
                page += 1;
            }
        }
        Ok(())
    }
    pub fn sprite_names(&mut self, name: &str, names: BTreeSet<&str>) -> Result<()> {
        ensure!(
            !self.assets.contains_key(name) && !names.contains(name),
            "Duplicate sprite atlas {name}"
        );
        self.group_names(name, names, ATLAS)
    }

    pub(super) fn group_names(
        &mut self,
        name: &str,
        names: BTreeSet<&str>,
        part: u16,
    ) -> Result<()> {
        let mut names = names.into_iter().collect::<Vec<_>>();
        names.sort_by_cached_key(|n| n.to_ascii_lowercase());
        let src = Source {
            file: "CoreStructuredImage",
            width: 0,
            height: 0,
            orientation: 1,
        };
        let mut data = src.header(
            0,
            100,
            &[0; 4],
            0,
            if part == ATLAS { 1005 } else { 1013 },
            None,
        );
        let start = data.len();
        words(&mut data, &[1013, 0, names.len().try_into()?, 0]);
        for sprite in names {
            words(&mut data, &[sprite.len().try_into()?]);
            data.extend(sprite.as_bytes());
        }
        set_length(&mut data, start + 4, start + 8)?;
        set_length(&mut data, 168, 184)?;
        self.add(
            name,
            Traits {
                scale: 1,
                ..Default::default()
            },
            part,
            data,
        );
        Ok(())
    }

    pub fn sprite_page(&mut self, name: &str, page: Page, t: Traits) -> Result<()> {
        let atlas_id = self.assets[name].1;
        let mut sheet = page.render();
        // Both the stored scanlines and link origins are bottom-up.
        image::imageops::flip_vertical_in_place(&mut sheet);
        let mut key = Vec::new();
        for (attr, v) in [
            (1u16, 9),
            (2, IMAGE),
            (8, t.page),
            (12, t.scale),
            (15, t.device),
            (17, atlas_id),
        ] {
            if v != 0 {
                key.extend(attr.to_le_bytes());
                key.extend(v.to_le_bytes());
            }
        }
        words(&mut key, &[0]);
        let mut ids = Vec::new();
        let scale = u32::from(t.scale) * 100;
        for sprite in page.sprites {
            let (w, h) = sprite.img.dimensions();
            let src = Source {
                file: &sprite.file,
                width: w,
                height: h,
                orientation: 1,
            };
            let gray = sprite.img.pixels().all(|p| p[0] == p[1] && p[1] == p[2]);
            let (format, space) = if gray { (b" 8AG", 2) } else { (b"BGRA", 1) };
            let mut data = src.header(
                sprite.intent as u32 | u32::from(sprite.mirror) << 6,
                scale,
                format,
                space,
                1003,
                None,
            );
            src.sheet_link(&mut data, sprite.x, sprite.y, 12, &key)?;
            if let Some([full_w, full_h, x, y]) = sprite.trim {
                data[204..208].copy_from_slice(&full_w.to_le_bytes());
                data[208..212].copy_from_slice(&full_h.to_le_bytes());
                words(&mut data, &[1011, 32, 1011, 0, full_w, full_h, x, y, w, h]);
                set_length(&mut data, 168, 184)?;
            }
            self.add(
                &sprite.name,
                Traits {
                    page: 0,
                    direction: sprite.direction,
                    ..t
                },
                IMAGE,
                data,
            );
            ids.push((sprite.direction, self.assets[&sprite.name].1));
        }
        let file = format!("ZZZZExplicitlyPackedAsset-{}.0.0-gamut0", t.scale);
        let src = Source {
            file: &file,
            width: sheet.width(),
            height: sheet.height(),
            orientation: 1,
        };
        let mut data = src.header(0, scale, b"BGRA", 1, 1004, None);
        let tail = data.split_off(184);
        words(&mut data, &[1001, 20, 1, 0, 0, 0, 0]);
        layers::sprite_links(&mut data, &mut ids, t.scale, t.device)?;
        data.extend(tail);
        set_length(&mut data, 168, 184)?;
        let payload = src.encode_bitmap(data, &sheet, t, false, &mut self.encoder)?;
        self.add(name, t, IMAGE, payload);
        Ok(())
    }
}
