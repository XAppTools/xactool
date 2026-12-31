//! Explicit CoreUI sprite sheets and their internal link records.
use super::{Catalog, IMAGE, Source, Traits, layers, set_length, words};
use crate::atlas::Page;
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

pub(super) const ATLAS: u16 = 127;

// For GA8 Deepmap2 the CSI row field describes the drawing context,
// not the size of the two-byte encoded samples.
fn gray_stride(header: &mut [u8], width: u32, opaque: bool) {
    let end = header.len();
    debug_assert_eq!(&header[end - 12..end - 8], &1007u32.to_le_bytes());
    let stride = if opaque { width } else { 4 * width }.next_multiple_of(32);
    header[end - 4..].copy_from_slice(&stride.to_le_bytes());
}

impl Source<'_> {
    fn sheet_link(
        &self,
        data: &mut Vec<u8>,
        x: u32,
        y: u32,
        layout: u16,
        geometry: Option<&super::geometry::Geometry>,
        key: &[u8],
    ) -> Result<()> {
        let (w, h) = (self.width, self.height);
        let tail = data.split_off(184);
        self.slices(data, geometry);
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

fn place(
    images: impl Iterator<Item = (u32, u32)>,
    limit: u32,
) -> Result<(u32, u32, Vec<(u32, u32)>)> {
    let mut width = 0;
    let mut height = 0;
    let mut positions = Vec::new();
    let mut area = 0;
    // Growing binary tree, visiting the right child before the bottom child.
    let mut free = Vec::<[u32; 4]>::new();
    for (iw, ih) in images {
        let (w, h) = (iw + 2, ih + 2);
        let mut branch = 0;
        let [x, y, a, b] = if let Some(i) = free.iter().position(|&[_, _, a, b]| a >= w && b >= h) {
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
        area += iw * ih;
        if area >= limit {
            break;
        }
    }
    ensure!(!positions.is_empty(), "Image exceeds sheet limit");
    width = (width + 1).next_multiple_of(2);
    height = (height + 1).next_multiple_of(2);
    Ok((width, height, positions))
}

pub(crate) fn classify(pixels: &[u8], vector: bool) -> (bool, bool) {
    let opaque = pixels.chunks_exact(4).all(|p| p[3] == 255);
    let gray = pixels.chunks_exact(4).all(|p| {
        let component = |c: u8| {
            if vector {
                u16::from(c)
            } else {
                (u16::from(c) * u16::from(p[3]) + 127) / 255
            }
        };
        component(p[0]) == component(p[1]) && component(p[1]) == component(p[2])
    });
    (opaque, gray)
}

pub(super) type Group = (u16, u16, u16, u16, bool, bool);

pub(super) struct Member {
    name: String,
    file: String,
    t: Traits,
    part: u16,
    id: u16,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    vector: bool,
    geometry: Option<super::geometry::Geometry>,
}

impl Catalog {
    pub fn rank_icons(&mut self, name: &str, ranks: &std::collections::BTreeMap<u16, u16>) {
        let id = self.assets[name].1;
        for (key, _) in &mut self.records {
            if key[16] == id && key[18] == super::ICON {
                key[7] = ranks[&key[7]];
            }
        }
        for item in self
            .image_pages
            .values_mut()
            .flatten()
            .filter(|i| i.id == id && i.part == super::ICON)
        {
            item.t.icon = ranks[&item.t.icon];
        }
    }

    pub fn wide_image(
        &mut self,
        name: &str,
        src: &Source<'_>,
        t: Traits,
        wide: &super::wide::Extended,
        vector: bool,
        pack: bool,
    ) -> Result<()> {
        let t = Traits { gamut: 1, ..t };
        let part = if t.icon == 0 { IMAGE } else { super::ICON };
        let id = self.register(name, part).1;
        let member = Member {
            name: name.into(),
            file: src.file.into(),
            t,
            part,
            id,
            width: src.width,
            height: src.height,
            pixels: wide.bytes.clone(),
            vector,
            geometry: None,
        };
        if pack
            && src.orientation == 1
            && t.subtype == 0
            && src.width.max(src.height) <= 1998
            && src.width * src.height <= 18050 * u32::from(t.scale)
        {
            self.image_pages
                .entry((t.scale, t.device, t.appearance, 1, wide.opaque, false))
                .or_default()
                .push(member);
        } else {
            let header = src.header(
                member.flags(),
                100 * u32::from(t.scale),
                b"WBGR",
                4,
                12,
                None,
            );
            let record = src.encode_wide(header, &wide.bytes, wide.opaque, t)?;
            self.add(name, t, part, record);
        }
        Ok(())
    }

    pub fn data_pixels(&mut self, name: &str, file: &str, t: Traits, image: image::RgbaImage) {
        let (width, height) = image.dimensions();
        if width.max(height) > 1998 || width * height > 18050 {
            return;
        }
        let (opaque, gray) = classify(&image, false);
        let id = self.register(name, IMAGE).1;
        // A PNG data asset keeps its raw rendition. Its pixels participate in
        // placement but have no image link of their own.
        let member = Member {
            name: name.into(),
            file: file.into(),
            t,
            part: 0,
            id,
            width,
            height,
            pixels: image.into_raw(),
            vector: false,
            geometry: None,
        };
        self.image_pages
            .entry((1, t.device, t.appearance, 0, opaque, gray))
            .or_default()
            .push(member);
    }

    pub fn queue_image(
        &mut self,
        name: &str,
        src: &Source<'_>,
        t: Traits,
        pixels: &[u8],
        vector: bool,
        source: Option<(Option<super::geometry::Geometry>, (bool, bool))>,
    ) -> Result<()> {
        let (w, h) = (src.width, src.height);
        ensure!(
            pixels.len() == w as usize * h as usize * 4,
            "Invalid RGBA dimensions"
        );
        let (geometry, (opaque, gray)) = match source {
            Some(value) => value,
            None => (None, classify(pixels, vector)),
        };
        let part = if t.icon == 0 { IMAGE } else { super::ICON };
        let id = self.register(name, part).1;
        let member = Member {
            name: name.into(),
            file: src.file.into(),
            t,
            part,
            id,
            width: w,
            height: h,
            geometry,
            pixels: pixels.to_vec(),
            vector,
        };
        if w.max(h) > 1998 || w * h > 18050 * u32::from(t.scale) {
            self.single_image(member, gray, opaque)?;
        } else {
            self.image_pages
                .entry((t.scale, t.device, t.appearance, 0, opaque, gray))
                .or_default()
                .push(member);
        }
        Ok(())
    }

    fn single_image(&mut self, image: Member, gray: bool, opaque: bool) -> Result<()> {
        if image.part == 0 {
            return Ok(());
        }
        let src = Source {
            file: &image.file,
            width: image.width,
            height: image.height,
            orientation: 1,
        };
        if image.t.gamut == 1 {
            let header = src.header(
                image.flags(),
                100 * u32::from(image.t.scale),
                b"WBGR",
                4,
                12,
                None,
            );
            let data = src.encode_wide(header, &image.pixels, opaque, image.t)?;
            self.add(&image.name, image.t, image.part, data);
            return Ok(());
        }
        let (format, space) = if gray { (b" 8AG", 2) } else { (b"BGRA", 1) };
        let header = src.header(
            image.flags(),
            u32::from(image.t.scale) * 100,
            format,
            space,
            12,
            image.geometry.as_ref(),
        );
        let mut header = header;
        if gray && image.t.shared && !image.t.lossless && image.part != super::ICON {
            gray_stride(&mut header, image.width, opaque);
        }
        let data = src.encode_bitmap(
            header,
            &image.pixels,
            image.t,
            image.vector,
            &mut self.encoder,
        )?;
        self.add(&image.name, image.t, image.part, data);
        Ok(())
    }

    pub(super) fn pack_images(&mut self) -> Result<()> {
        let mut pages = std::collections::BTreeMap::new();
        for ((scale, device, appearance, gamut, opaque, gray), mut items) in
            std::mem::take(&mut self.image_pages)
        {
            if items.len() == 1 {
                self.single_image(items.pop().unwrap(), gray, opaque)?;
                continue;
            }
            items.sort_by_key(|i| {
                (
                    std::cmp::Reverse(i.width * i.height),
                    i.t.direction,
                    i.t.icon != 0,
                    i.id,
                    i.t.icon,
                )
            });
            let (format, space) = if gamut == 1 {
                (b"WBGR", 4)
            } else if gray {
                (b" 8AG", 2)
            } else {
                (b"BGRA", 1)
            };
            let page = pages
                .entry((scale, device, appearance, gamut))
                .or_insert(0usize);
            let mut remaining = items.as_slice();
            while !remaining.is_empty() {
                let (width, height, positions) = place(
                    remaining.iter().map(|i| (i.width, i.height)),
                    18050 * u32::from(scale),
                )?;
                let (members, rest) = remaining.split_at(positions.len());
                remaining = rest;
                let only_icons = members.iter().all(|m| m.part == super::ICON);
                let t = Traits {
                    shared: true,
                    lossless: members.iter().any(|m| m.t.lossless),
                    icon: u16::from(only_icons),
                    scale,
                    device,
                    appearance,
                    gamut,
                    page: (*page).try_into()?,
                    ..Default::default()
                };
                *page += 1;
                let mut tokens = Vec::new();
                for (attr, v) in [
                    (1u16, 9),
                    (2, IMAGE),
                    (8, t.page),
                    (12, scale),
                    (15, device),
                    (24, gamut),
                    (7, appearance),
                ] {
                    if v != 0 {
                        tokens.extend(attr.to_le_bytes());
                        tokens.extend(v.to_le_bytes());
                    }
                }
                words(&mut tokens, &[0]);
                let bpp = if gamut == 1 { 8 } else { 4 };
                let mut pixels = vec![0; (width * height) as usize * bpp];
                if opaque && gray {
                    for p in pixels.chunks_exact_mut(4) {
                        p[3] = 255;
                    }
                }
                for (image, (x, y)) in members.iter().zip(positions) {
                    let (w, h) = (image.width, image.height);
                    for j in 0..h + 2 {
                        for i in 0..w + 2 {
                            let s = bpp * ((j.clamp(1, h) - 1) * w + i.clamp(1, w) - 1) as usize;
                            let d = bpp * ((height - y - h - 1 + j) * width + x + i - 1) as usize;
                            let p = &image.pixels[s..s + bpp];
                            pixels[d..d + bpp].copy_from_slice(p);
                            if gamut == 0 && !image.vector && p[3] != 255 {
                                for c in &mut pixels[d..d + 3] {
                                    *c = ((u16::from(*c) * u16::from(p[3]) + 127) / 255) as u8;
                                }
                            }
                        }
                    }
                    if image.part == 0 {
                        continue;
                    }
                    let src = Source {
                        file: &image.file,
                        width: w,
                        height: h,
                        orientation: 1,
                    };
                    let mut link = src.header(
                        image.flags(),
                        100 * u32::from(scale),
                        format,
                        space,
                        1003,
                        None,
                    );
                    src.sheet_link(
                        &mut link,
                        x,
                        y,
                        image.geometry.as_ref().map_or(12, |g| g.layout as u16),
                        image.geometry.as_ref(),
                        &tokens,
                    )?;
                    self.add(&image.name, image.t, image.part, link);
                }
                let file = format!(
                    "ZZZZPackedAsset-{scale}.{}.{}-gamut{gamut}",
                    u8::from(opaque),
                    u8::from(gray)
                );
                let src = Source {
                    file: &file,
                    width,
                    height,
                    orientation: 1,
                };
                let mut header = src.header(0, 100 * u32::from(scale), format, space, 1004, None);
                let tail = header.split_off(184);
                words(&mut header, &[1001, 20, 1, 0, 0, 0, 0]);
                header.extend(tail);
                set_length(&mut header, 168, 184)?;
                if gray && !only_icons && !t.lossless {
                    gray_stride(&mut header, width, opaque);
                }
                let offset = header.len();
                let mut data = if gamut == 1 {
                    src.encode_wide(header, &pixels, opaque, t)?
                } else {
                    src.encode_bitmap(header, &pixels, t, true, &mut self.encoder)?
                };
                // Opaque color sheets leave unused area transparent. The
                // opaque bit describes the linked images, not the padding.
                if opaque {
                    data[offset + 4] |= 2;
                }
                self.records
                    .push((Traits { icon: 0, ..t }.key(0, 9, IMAGE), data));
            }
        }
        Ok(())
    }
}

impl Member {
    fn flags(&self) -> u32 {
        if self.part == super::ICON {
            0
        } else {
            self.t.intent as u32
                | u32::from(self.t.mirror) << 6
                | u32::from(self.vector) << 2
                | u32::from(self.t.keeps_vector) << 8
        }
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
                let (width, height, positions) = place(
                    images[first..]
                        .iter()
                        .map(|g| (g.pix.width(), g.pix.height())),
                    18050 * u32::from(scale),
                )?;
                let t = Traits {
                    scale,
                    shared: images[first].traits.shared,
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
                    src.sheet_link(&mut data, x, y, 0, None, &tokens)?;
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
                if t.shared {
                    gray_stride(&mut header, width, false);
                }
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

    pub fn sprite_tree(
        &mut self,
        name: &str,
        mut sprites: Vec<crate::atlas::Sprite>,
        traits: Traits,
        mac: bool,
    ) -> Result<()> {
        sprites.sort_by_cached_key(|s| {
            (
                std::cmp::Reverse(s.img.width() * s.img.height()),
                s.direction,
                self.register(&s.name, IMAGE).1,
            )
        });
        let mut page = 0usize;
        let mut sprites = sprites.into_iter();
        while !sprites.as_slice().is_empty() {
            let (width, height, positions) = place(
                sprites.as_slice().iter().map(|s| s.img.dimensions()),
                2048 * 2048 * 85 / 100,
            )?;
            let mut sheet = Page::default();
            sheet.width = width;
            sheet.height = height;
            for (mut sprite, (x, y)) in sprites.by_ref().take(positions.len()).zip(positions) {
                sprite.x = x;
                sprite.y = y;
                image::imageops::flip_vertical_in_place(&mut sprite.img);
                sheet.sprites.push(sprite);
            }
            self.sprite_page(
                name,
                sheet,
                Traits {
                    page: page.try_into()?,
                    ..traits
                },
                mac,
            )?;
            page += 1;
        }
        Ok(())
    }
    pub fn sprite_page(&mut self, name: &str, page: Page, t: Traits, mac: bool) -> Result<()> {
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
            (24, t.gamut),
            (7, super::appearance_key(t.appearance, mac)),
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
            let gray = sprite
                .img
                .pixels()
                .all(|p| p[3] == 0 || p[0] == p[1] && p[1] == p[2]);
            let (format, space) = if gray { (b" 8AG", 2) } else { (b"BGRA", 1) };
            let mut data = src.header(
                sprite.intent as u32 | u32::from(sprite.mirror) << 6,
                scale,
                format,
                space,
                1003,
                None,
            );
            src.sheet_link(&mut data, sprite.x, sprite.y, 12, None, &key)?;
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
        let file = format!("ZZZZExplicitlyPackedAsset-{}.0.0-gamut{}", t.scale, t.gamut);
        let src = Source {
            file: &file,
            width: sheet.width(),
            height: sheet.height(),
            orientation: 1,
        };
        let mut data = src.header(0, scale, b"BGRA", 1 + u32::from(t.gamut), 1004, None);
        let tail = data.split_off(184);
        words(&mut data, &[1001, 20, 1, 0, 0, 0, 0]);
        layers::sprite_links(
            &mut data,
            &mut ids,
            Traits {
                appearance: super::appearance_key(t.appearance, mac),
                ..t
            },
            mac,
        )?;
        data.extend(tail);
        set_length(&mut data, 168, 184)?;
        let payload = src.encode_bitmap(data, &sheet, t, false, &mut self.encoder)?;
        self.add(name, t, IMAGE, payload);
        Ok(())
    }
}
