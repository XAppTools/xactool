use crate::bom::Store;
use anyhow::{Context, Result, bail, ensure};
use lzfse_rust::LzfseEncoder;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod coverage;
mod dmp2;
pub(crate) mod drawing;
pub mod geometry;
pub(crate) mod jpeg;
pub mod layers;
mod lzfse;
mod metadata;
pub(crate) mod pdf;
mod qsort;
mod recognition;
pub mod sheets;
mod stroke;
pub mod texture;
pub mod wide;
pub const TINTED: u16 = 10;
pub const ICON: u16 = 220;
pub const IMAGE: u16 = 181;
pub const VECTOR: u16 = 42;
pub const COLOR: u16 = 217;
const GLYPH: u16 = 59;
const ATTRS: [u32; 21] = [
    7, 13, 12, 15, 16, 26, 27, 9, 8, 25, 24, 4, 20, 21, 23, 22, 17, 1, 2, 3, 11,
];
// AppKit/CoreUI uses this order for its baseline key format. Other
// attributes are included when the selected asset slots require them.
const MAC_ATTRIBUTES: [u32; 9] = [7, 13, 1, 2, 3, 17, 9, 11, 12];
const MAC_APPEARANCES: [u16; 6] = [0, 1, 3, 6, 8, 5];
fn appearance_key(id: u16, mac: bool) -> u16 {
    if mac && id != TINTED {
        MAC_APPEARANCES[id as usize]
    } else {
        id
    }
}
const AUTHOR: &str = "xcasset-compiler clean-room CAR writer (Assets.car v1)";
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Intent {
    Original = 0,
    Template = 8,
    #[default]
    #[serde(alias = "default")]
    Automatic = 16,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Traits {
    pub appearance: u16,
    pub locale: u16,
    pub scale: u16,
    pub device: u16,
    pub subtype: u16,
    pub icon: u16,
    pub page: u16,
    pub weight: u16,
    pub size: u16,
    pub direction: u16,
    pub heif: bool,
    pub intent: Intent,
    pub keeps_vector: bool,
    pub mirror: bool,
    pub space: bool,
    pub shared: bool,
    pub lossless: bool,
    pub astc: Option<texture::Footprint>,
    pub gamut: u16,
    pub graphics: u16,
    pub memory: u16,
    pub height_class: u16,
    pub width_class: u16,
}
impl Traits {
    fn key(self, id: u16, element: u16, part: u16) -> [u16; ATTRS.len()] {
        let t = self;
        [
            t.appearance,
            t.locale,
            t.scale,
            t.device,
            t.subtype,
            t.weight,
            t.size,
            t.icon,
            t.page,
            if t.weight != 0 {
                5
            } else if t.heif {
                2
            } else {
                0
            },
            t.gamut,
            t.direction,
            t.width_class,
            t.height_class,
            t.graphics,
            t.memory,
            id,
            element,
            part,
            0,
            0,
        ]
    }
}
#[derive(Default)]
pub struct Catalog {
    pub encoder: LzfseEncoder,
    records: Vec<([u16; ATTRS.len()], Vec<u8>)>,
    assets: BTreeMap<String, ([u32; ATTRS.len()], u16, u16)>,
    appearances: BTreeSet<u16>,
    locales: BTreeMap<String, u16>,
    identifiers: BTreeSet<u16>,
    image_pages: BTreeMap<sheets::Group, Vec<sheets::Member>>,
    glyph_pages: BTreeMap<u16, Vec<sheets::GlyphImage>>,
}
fn words(v: &mut Vec<u8>, ns: &[u32]) {
    v.extend(ns.iter().flat_map(|x| x.to_le_bytes()));
}
fn padded(v: &mut Vec<u8>, s: &str, len: usize) {
    let end = v.len() + len;
    v.extend_from_slice(&s.as_bytes()[..len.min(s.len())]);
    v.resize(end, 0);
}
impl Catalog {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.image_pages.is_empty() && self.glyph_pages.is_empty()
    }

    pub fn locale(&mut self, language: &str) -> Result<u16> {
        let next = u16::try_from(self.locales.len() + 1).context("Too many asset locales")?;
        Ok(*self.locales.entry(language.to_owned()).or_insert(next))
    }
    fn register(&mut self, name: &str, part: u16) -> &mut ([u32; ATTRS.len()], u16, u16) {
        self.assets.entry(name.to_owned()).or_insert_with(|| {
            // CoreUI folds a 64-bit djb2 state in little-endian word order.
            let hash = name.bytes().fold(100_823u64, |h, b| {
                h.wrapping_mul(33).wrapping_add(u64::from(b))
            });
            let limbs = [
                hash as u16,
                (hash >> 16) as u16,
                (hash >> 32) as u16,
                (hash >> 48) as u16,
            ];
            let mut id = limbs
                .iter()
                .fold(0u16, |h, b| h.wrapping_mul(33).wrapping_add(*b));
            if self.identifiers.len() < usize::from(u16::MAX)
                && (id == 0 || !self.identifiers.insert(id))
            {
                id = limbs.into_iter().fold(0, |h, b| h ^ b).wrapping_add(1);
                while id == 0 || !self.identifiers.insert(id) {
                    id = id.wrapping_add(1);
                }
            }
            (
                [0; ATTRS.len()],
                id,
                if part == VECTOR { IMAGE } else { part },
            )
        })
    }
    pub fn add(&mut self, name: &str, t: Traits, part: u16, data: Vec<u8>) {
        let (mask, id, facet) = self.register(name, part);
        let key = t.key(
            *id,
            match *facet {
                0 => 41,
                sheets::ATLAS => 9,
                _ => 85,
            },
            part,
        );
        for ((slot, a), v) in mask.iter_mut().zip(ATTRS).zip(key) {
            *slot |= if a == 16 && v == 1792 {
                1 << 16
            } else if matches!(a, 7 | 17 | 1 | 2) || v >= 32 {
                u32::MAX
            } else {
                1 << v
            };
        }
        self.appearances.insert(t.appearance);
        self.records.push((key, data));
    }
    pub fn icon_sizes(
        &mut self,
        name: &str,
        device: u16,
        subtype: u16,
        sizes: &BTreeSet<(u16, u16)>,
    ) -> Result<()> {
        let mut data = Source {
            file: name,
            width: 0,
            height: 0,
            orientation: 1,
        }
        .header(0, 0, &[0; 4], 0, 1010, None);
        let start = data.len();
        data.extend(b"SISM");
        words(&mut data, &[1, sizes.len().try_into()?]);
        for &(index, half) in sizes {
            let points = u32::from(half) / 2;
            words(&mut data, &[points, points, index.into()]);
        }
        set_length(&mut data, 180, start)?;
        self.add(
            name,
            Traits {
                scale: 1,
                device,
                subtype,
                ..Default::default()
            },
            218,
            data,
        );
        Ok(())
    }
    pub fn symbol(
        &mut self,
        name: &str,
        file: &str,
        mut t: Traits,
        symbol: &crate::glyph::Symbol,
        intent: u32,
        mirror: bool,
        profile: Option<crate::device::Profile>,
        mac: bool,
    ) -> Result<()> {
        t.scale = 1;
        let source = Source {
            file,
            width: 0,
            height: 0,
            orientation: 1,
        };
        let layers = u32::from(symbol.has_multicolor_layers)
            | (u32::from(symbol.has_hierarchical_layers) << 1);
        for glyph in &symbol.glyphs {
            t.weight = glyph.weight as u16;
            t.size = glyph.size as u16;
            ensure!(
                [
                    glyph.baseline,
                    glyph.capline,
                    glyph.left_margin,
                    glyph.right_margin
                ]
                .into_iter()
                .all(f32::is_finite),
                "Invalid glyph metrics in {file}"
            );
            let mut data = source.header(4 | (u32::from(mirror) << 6), 100, b" GVS", 0, 1017, None);
            let vertical = glyph.vertical_margin.to_bits();
            use crate::glyph::{Size, Weight};
            // The point-size cache is derived from iOS reference glyphs.
            // Desktop symbols keep their vector glyph records.
            let drawing = match (mac, glyph.weight, glyph.size) {
                (false, Weight::Regular, Size::Medium) => Some(glyph.svg.as_str()),
                (false, Weight::Regular, Size::Small) => symbol.derived_medium.as_deref(),
                _ => None,
            };
            let cache = drawing.is_some();
            const POINTS: [u32; 3] = [15, 17, 20];
            words(
                &mut data,
                &[
                    1018,
                    if cache { 64 } else { 40 },
                    3 | (u32::from(symbol.is_interpolatable) << 2),
                    crate::glyph::Glyph::POINT_SIZE,
                    glyph.baseline.to_bits(),
                    glyph.capline.to_bits(),
                    symbol.version.to_bits(),
                    glyph.left_margin.to_bits(),
                    vertical,
                    glyph.right_margin.to_bits(),
                    vertical,
                    if cache { POINTS.len() as u32 } else { 0 },
                ],
            );
            if cache {
                for (i, points) in POINTS.into_iter().enumerate() {
                    words(&mut data, &[i as u32, points]);
                }
            }
            words(&mut data, &[1019, 12, 1, intent, layers]);
            set_length(&mut data, 168, 184)?;
            raw_payload(
                &mut data,
                glyph.svg.as_bytes(),
                if t.shared {
                    Storage::Smallest
                } else {
                    Storage::Lzfse
                },
            )?;
            self.add(name, t, GLYPH, data);
            if let Some(drawing) = drawing {
                let svg =
                    drawing.replacen("<svg ", r#"<svg xmlns="http://www.w3.org/2000/svg" "#, 1);
                let tree = crate::assets::svg_tree(svg.as_bytes())?;
                for scale in profile.map_or(1..=3, |p| p.scale..=p.scale) {
                    for (i, points) in POINTS.into_iter().enumerate() {
                        let factor = f64::from(points) * f64::from(scale)
                            / f64::from(crate::glyph::Glyph::POINT_SIZE);
                        // Size the cache before rounding the SVG viewBox to text or f32.
                        let (width, height) = if glyph.size == Size::Medium {
                            (glyph.drawing_size.width, glyph.drawing_size.height)
                        } else {
                            (
                                f64::from(tree.size().width()),
                                f64::from(tree.size().height()),
                            )
                        };
                        let height = height * factor;
                        let w = (width * factor).ceil() as u32;
                        let h = height.ceil() as u32;
                        crate::assets::dimensions(w, h)?;
                        let mut pix =
                            resvg::tiny_skia::Pixmap::new(w, h).context("Invalid symbol size")?;
                        let transform =
                            resvg::tiny_skia::Transform::from_scale(factor as f32, factor as f32)
                                .post_translate(0., (f64::from(h) - height) as f32);
                        if !t.shared
                            || !drawing::render(
                                &tree,
                                &mut pix,
                                (width * factor, height),
                                Some((&glyph.svg, factor)),
                            )
                        {
                            resvg::render(&tree, transform, &mut pix.as_mut());
                        }
                        let src = Source {
                            file,
                            width: w,
                            height: h,
                            orientation: 1,
                        };

                        let key = Traits {
                            scale,
                            icon: i as u16,
                            size: Size::Medium as u16,
                            ..t
                        };
                        if t.space && w * h <= 18050 * u32::from(scale) && w.max(h) <= 1998 {
                            self.glyph_pages
                                .entry(scale)
                                .or_default()
                                .push(sheets::GlyphImage {
                                    name: name.into(),
                                    file: file.into(),
                                    traits: key,
                                    pix,
                                    id: self.assets[name].1,
                                });
                            continue;
                        }
                        let header = src.header(4, 100 * u32::from(scale), b" 8AG", 2, 12, None);
                        let bitmap =
                            src.encode_bitmap(header, pix.data(), key, true, &mut self.encoder)?;
                        self.add(name, key, IMAGE, bitmap);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn finish(mut self, minimum: &str, mac: bool) -> Result<Vec<u8>> {
        self.pack_images()?;
        self.pack_glyphs()?;
        ensure!(
            self.identifiers.len() == self.assets.len(),
            "Too many distinct asset names"
        );
        let mut bom = Store::new();
        let mut header = b"RATC".to_vec();
        words(&mut header, &[970, 17, 0, self.records.len().try_into()?]);
        padded(&mut header, "@(#)PROGRAM:CoreUI  PROJECT:CoreUI-970.1", 128);
        padded(&mut header, AUTHOR, 256);
        header.extend([0; 16]);
        words(&mut header, &[0, 2, 1, if mac { 1 } else { 2 }]);
        bom.named("CARHEADER", &header)?;
        let mut attrs: Vec<_> = (0..ATTRS.len())
            .filter(|&i| {
                let used = self.records.iter().any(|(k, _)| k[i] != 0);
                if mac {
                    (MAC_ATTRIBUTES.contains(&ATTRS[i]) && ATTRS[i] != 9) || used
                } else {
                    !matches!(ATTRS[i], 3 | 4 | 8 | 9 | 11 | 20..=27) || used
                }
            })
            .collect();
        if mac {
            attrs.sort_by_key(|&i| {
                MAC_ATTRIBUTES
                    .iter()
                    .position(|&a| a == ATTRS[i])
                    .unwrap_or(MAC_ATTRIBUTES.len() + i)
            });
        }
        bom.tree(
            "RENDITIONS",
            self.records
                .into_iter()
                .map(|(mut key, data)| {
                    key[0] = appearance_key(key[0], mac);
                    (
                        attrs.iter().flat_map(|&i| key[i].to_le_bytes()).collect(),
                        data,
                    )
                })
                .collect(),
        )?;
        let n = attrs.len() as u32;
        let mut facets = vec![];
        let mut bitmap = vec![];
        for (name, (mask, id, part)) in self.assets {
            let mut facet = match part {
                0 => vec![0, 0, 2, 1, 41, 17, id],
                sheets::ATLAS => vec![0, 0, 2, 1, 9, 17, id],
                _ => vec![0, 0, 3, 1, 85, 2, part, 17, id],
            };
            if part == GLYPH {
                facet[2] = 4;
                facet[6] = IMAGE;
                facet.extend([25, 5]);
            }
            facets.push((
                name.into_bytes(),
                facet.into_iter().flat_map(u16::to_le_bytes).collect(),
            ));
            let mut descriptor = vec![];
            words(&mut descriptor, &[1, 0, 4 * (n + 1), n]);
            for &i in &attrs {
                words(&mut descriptor, &[mask[i]]);
            }
            bitmap.push((id.into(), descriptor));
        }
        bom.tree("FACETKEYS", facets)?;
        if !self.locales.is_empty() {
            bom.tree(
                "LOCALIZATIONKEYS",
                self.locales
                    .into_iter()
                    .map(|(name, id)| (name.into_bytes(), id.to_le_bytes().to_vec()))
                    .collect(),
            )?;
        }
        self.appearances.insert(0);
        // Desktop catalogs use the AppKit appearance names. The numbers are
        // catalog-local identifiers, shared by this table and rendition keys.
        let names = if mac {
            [
                "NSAppearanceNameSystem",
                "NSAppearanceNameDarkAqua",
                "NSAppearanceNameAccessibilitySystem",
                "NSAppearanceNameAccessibilityDarkAqua",
                "NSAppearanceNameAqua",
                "NSAppearanceNameAccessibilityHighContrastAqua",
            ]
        } else {
            [
                "UIAppearanceAny",
                "UIAppearanceDark",
                "UIAppearanceHighContrastAny",
                "UIAppearanceHighContrastDark",
                "UIAppearanceLight",
                "UIAppearanceHighContrastLight",
            ]
        };
        bom.tree(
            "APPEARANCEKEYS",
            self.appearances
                .into_iter()
                .map(|id| {
                    (
                        (if id == TINTED {
                            "ISAppearanceTintable"
                        } else {
                            names[id as usize]
                        })
                        .as_bytes()
                        .to_vec(),
                        appearance_key(id, mac).to_le_bytes().to_vec(),
                    )
                })
                .collect(),
        )?;
        let mut format = b"tmfk".to_vec();
        words(&mut format, &[0, n]);
        for i in attrs {
            words(&mut format, &[ATTRS[i]]);
        }
        bom.named("KEYFORMAT", &format)?;
        let mut meta = b"META".to_vec();
        meta.resize(256, 0);
        for s in [minimum, if mac { "macosx" } else { "ios" }, AUTHOR] {
            meta.extend([0; 4]);
            padded(&mut meta, s, 252);
        }
        meta.extend([0; 4]);
        bom.named("EXTENDED_METADATA", &meta)?;
        bitmap.sort_by_key(|r| r.0);
        bom.bitmap(bitmap)?;
        bom.finish()
    }
}

pub struct Source<'a> {
    pub file: &'a str,
    pub width: u32,
    pub height: u32,
    pub orientation: u32,
}
impl Source<'_> {
    fn slices(&self, out: &mut Vec<u8>, geometry: Option<&geometry::Geometry>) {
        let (w, h) = (self.width, self.height);
        let full = [[0, 0, w, h]];
        let slices = geometry.map_or(full.as_slice(), |g| g.slices.as_slice());
        let n = slices.len() as u32;
        words(out, &[1001, 4 + 16 * n, n]);
        for rect in slices {
            words(out, rect);
        }
        words(out, &[1003, 28, 1]);
        words(out, &geometry.map_or([0; 4], |g| g.insets));
        words(out, &geometry.map_or([w, h], |g| g.alignment_size));
    }
    fn header(
        &self,
        flags: u32,
        scale: u32,
        format: &[u8; 4],
        space: u32,
        layout: u32,
        geometry: Option<&geometry::Geometry>,
    ) -> Vec<u8> {
        let (w, h) = (self.width, self.height);
        let bitmap = matches!(format, b"BGRA" | b" 8AG" | b"WBGR");
        let mut out = b"ISTC".to_vec();
        let (x, y) = if bitmap || layout == 1019 {
            (w, h)
        } else {
            (0, 0)
        };
        words(
            &mut out,
            &[
                1,
                flags,
                x,
                y,
                scale,
                u32::from_le_bytes(*format),
                space,
                0,
                geometry.map_or(layout, |g| g.layout),
            ],
        );
        padded(&mut out, self.file, 127);
        out.push(0);
        words(&mut out, &[0, 1, 0, 0]);
        if layout == 12 {
            self.slices(&mut out, geometry);
        }
        words(
            &mut out,
            &[
                1004,
                8,
                0,
                if matches!(layout, 1005 | 1009 | 1021 | 1010) {
                    0
                } else {
                    1f32.to_bits()
                },
                1006,
                4,
                self.orientation,
            ],
        );
        if bitmap && !matches!(layout, 1003 | 1007 | 1008) {
            let stride = (w * match format {
                b" 8AG" => 2,
                b"WBGR" => 8,
                _ => 4,
            })
            .next_multiple_of(32);
            words(&mut out, &[1007, 4, stride]);
        }
        let len = out.len() as u32 - 184;
        out[168..172].copy_from_slice(&len.to_le_bytes());
        out
    }
    pub fn preserved(
        &self,
        bytes: &[u8],
        t: Traits,
        vector: Option<(&[u8; 4], u32)>,
    ) -> Result<Vec<u8>> {
        let mut out = if let Some((format, space)) = vector {
            self.header(4 | (u32::from(t.mirror) << 6), 0, format, space, 9, None)
        } else {
            self.header(
                t.intent as u32 | (u32::from(t.mirror) << 6) | (u32::from(t.keeps_vector) << 8),
                100 * u32::from(t.scale.max(1)),
                if t.heif { b"FIEH" } else { b"GEPJ" },
                0,
                12,
                None,
            )
        };
        raw_payload(
            &mut out,
            bytes,
            match vector {
                None => Storage::Raw,
                Some(_) if !t.shared => Storage::Lzfse,
                Some((b" FDP", _)) => Storage::Raw,
                Some(_) => Storage::Smallest,
            },
        )?;
        Ok(out)
    }
    pub fn raster(
        &self,
        mut image: image::RgbaImage,
        mut traits: Traits,
        color_space: u16,
        compression: Option<&str>,
        encoder: &mut LzfseEncoder,
        geometry: Option<&geometry::Geometry>,
    ) -> Result<Vec<u8>> {
        // The gamut selector stays in the catalog key. The CSI records the
        // actual color space, which can differ from the display selector.
        traits.gamut = color_space;
        let bitmap = |pixels: &image::RgbaImage, encoder: &mut LzfseEncoder| {
            self.bitmap(pixels, traits, false, encoder, geometry)
        };
        if !matches!(compression, Some("automatic" | "lossy")) {
            return bitmap(&image, encoder);
        }
        let automatic = compression == Some("automatic");
        let lossless = automatic.then(|| bitmap(&image, encoder)).transpose()?;
        let candidate = if geometry.is_none() && image.pixels().all(|p| p[3] == 255) {
            use image::ImageEncoder;
            let mut jpeg = Vec::new();
            let mut writer = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
            if color_space == 1 {
                writer.set_icc_profile(moxcms::ColorProfile::new_display_p3().encode()?)?;
            }
            writer.encode_image(&image::DynamicImage::ImageRgba8(image).into_rgb8())?;
            self.preserved(&jpeg, traits, None)?
        } else {
            // JPEG cannot carry transparency or the cap inset records.
            // Quantize only straight RGB, preserving all alpha samples.
            for pixel in image.pixels_mut() {
                for value in &mut pixel.0[..3] {
                    let six = (u16::from(*value) * 63 + 127) / 255;
                    *value = ((six * 255 + 31) / 63) as u8;
                }
            }
            bitmap(&image, encoder)?
        };
        Ok(lossless
            .filter(|data| data.len() <= candidate.len())
            .unwrap_or(candidate))
    }

    pub fn bitmap(
        &self,
        rgba: &[u8],
        t: Traits,
        vector: bool,
        encoder: &mut LzfseEncoder,
        geometry: Option<&geometry::Geometry>,
    ) -> Result<Vec<u8>> {
        let flags = (t.intent as u32)
            | (u32::from(t.mirror) << 6)
            | (u32::from(vector) << 2)
            | (u32::from(t.keeps_vector) << 8);
        let out = self.header(
            flags,
            100 * u32::from(t.scale.max(1)),
            b"BGRA",
            1 + u32::from(t.gamut),
            12,
            geometry,
        );
        if let Some(footprint) = t.astc {
            return texture::image_payload(out, rgba, self.width, self.height, footprint, encoder);
        }
        self.encode_bitmap(out, rgba, t, vector, encoder)
    }

    pub fn icon_bitmap(
        &self,
        rgba: &[u8],
        t: Traits,
        original: bool,
        encoder: &mut LzfseEncoder,
    ) -> Result<Vec<u8>> {
        let gray =
            original && t.gamut == 0 && rgba.chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2]);
        let out = self.header(
            0,
            100 * u32::from(t.scale.max(1)),
            if gray { b" 8AG" } else { b"BGRA" },
            if gray { 2 } else { 1 + u32::from(t.gamut) },
            12,
            None,
        );
        self.encode_bitmap(out, rgba, t, false, encoder)
    }

    fn encode_bitmap(
        &self,
        mut out: Vec<u8>,
        rgba: &[u8],
        t: Traits,
        vector: bool,
        encoder: &mut LzfseEncoder,
    ) -> Result<Vec<u8>> {
        let (w, h) = (self.width, self.height);
        let pixel_size = if &out[24..28] == b" 8AG" { 2 } else { 4 };
        let stride = (w as usize * pixel_size).next_multiple_of(32);
        if t.shared && t.icon == 0 && !t.lossless && w.max(h) <= 65535 {
            ensure!(
                w > 0 && h > 0 && rgba.len() == w as usize * h as usize * 4,
                "Invalid shared bitmap"
            );
            let mut pixels = Vec::with_capacity(rgba.len() / 4 * pixel_size);
            let mut opaque = true;
            for p in rgba.chunks_exact(4) {
                let a = p[3];
                opaque &= a == 255;
                let sample = |c: u8| {
                    if vector {
                        c
                    } else {
                        ((u16::from(c) * u16::from(a) + 127) / 255) as u8
                    }
                };
                if pixel_size == 4 {
                    pixels.extend([sample(p[2]), sample(p[1])]);
                }
                pixels.extend([sample(p[0]), a]);
            }
            let start = out.len();
            let encode = if pixel_size == 2 {
                dmp2::encode_gray
            } else {
                dmp2::encode
            };
            out.extend(
                encode(w as usize, h as usize, &pixels, opaque).map_err(anyhow::Error::msg)?,
            );
            set_length(&mut out, 180, start)?;
            return Ok(out);
        }
        if pixel_size == 2
            && t.icon == 0
            && u32::from_le_bytes(out[36..40].try_into().unwrap()) == 1004
            && (3 * w + 1).next_multiple_of(16) * h <= 2 * 1024 * 1024
        {
            ensure!(
                w > 0 && h > 0 && rgba.len() == w as usize * h as usize * 4,
                "Invalid glyph sheet dimensions"
            );
            let samples = rgba.chunks_exact(4).flat_map(|p| [p[0], p[3]]).collect();
            let start = out.len();
            Deepmap::Gray(samples).try_replace(
                &mut out,
                start,
                w.try_into()?,
                h.try_into()?,
                encoder,
            )?;
            set_length(&mut out, 180, start)?;
            return Ok(out);
        }
        let start = out.len();
        out.extend(b"MLEC");
        ensure!(
            w > 0 && h > 0 && rgba.len() == w as usize * h as usize * 4,
            "Invalid RGBA dimensions"
        );
        let size = stride * h as usize;
        // Symbol caches also use the icon index for their point size.
        let icon = t.icon != 0 && (!vector || t.shared);
        let single = icon && size < 4096 * pixel_size;
        let parts = if single {
            1
        } else if icon {
            ((size + 4096) / 8192).clamp(2, 3) as u32
        } else if h.is_multiple_of(3) {
            3
        } else {
            1
        };
        let rows = (h / parts).max(1);
        let chunks = h.div_ceil(rows);
        words(
            &mut out,
            &[u32::from(!single), 4, if single { 0 } else { chunks }],
        );
        let mut buffer = vec![0; stride * rows as usize];
        let mut opaque = true;
        let deepmap = t.space
            && !vector
            && t.icon == 0
            && t.gamut == 0
            && matches!(t.intent, Intent::Original | Intent::Automatic)
            && w.max(h) <= u16::MAX as u32
            && w as u64 * h as u64 >= 4096;
        let mut indexed = deepmap.then(Palette::default);
        for chunk in rgba.chunks(w as usize * 4 * rows as usize) {
            let count = chunk.len() / (w as usize * 4);
            let bgra = &mut buffer[..count * stride];
            for (src, dst) in chunk
                .chunks_exact(w as usize * 4)
                .zip(bgra.chunks_exact_mut(stride))
            {
                if pixel_size == 2 {
                    for (p, q) in src.chunks_exact(4).zip(dst.chunks_exact_mut(2)) {
                        opaque &= p[3] == 255;
                        let g = if vector {
                            p[0]
                        } else {
                            ((u16::from(p[0]) * u16::from(p[3]) + 127) / 255) as u8
                        };
                        q.copy_from_slice(&[g, p[3]]);
                    }
                    continue;
                }
                for (p, q) in src
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    let a = p[3];
                    opaque &= a == 255;
                    let premul = |c: u8| {
                        if vector || a == 255 {
                            c
                        } else {
                            ((u16::from(c) * u16::from(a) + 127) / 255) as u8
                        }
                    };
                    q.copy_from_slice(&[premul(p[2]), premul(p[1]), premul(p[0]), a]);
                }
            }
            if let Some(table) = &mut indexed
                && !table.append(bgra, stride, w as usize)
            {
                indexed = None;
            }
            if single && size < 4096 {
                let packed = icon_runs(bgra, w as usize, stride, pixel_size);
                let data = if packed.len() < size {
                    out[start + 8] = 1;
                    packed.as_slice()
                } else {
                    out[start + 8] = 0;
                    &*bgra
                };
                out.extend(data);
                set_length(&mut out, start + 12, start + 16)?;
                break;
            }
            if !single {
                out.extend(b"KCBC");
                words(&mut out, &[0, 0, count as u32, 0]);
            }
            let offset = out.len();
            if icon {
                out.extend(lzfse::encode_stream(bgra));
            } else {
                encoder.encode_bytes(bgra, &mut out)?;
            }
            set_length(&mut out, offset - 4, offset)?;
        }
        if opaque {
            out[start + 4] |= 2;
            if let Some(table) = indexed {
                table.try_packed(&mut out, start, w as usize, encoder)?;
            } else if deepmap {
                // Legacy dmap stores independent tiles of at most 256 x 256.
                if w <= 256 && h <= 256 {
                    let mut pixels = Vec::with_capacity(rgba.len());
                    for &[r, g, b, a] in rgba.as_chunks::<4>().0 {
                        pixels.extend([b, g, r, a]);
                    }
                    Deepmap::Legacy(pixels)
                        .try_replace(&mut out, start, w as u16, h as u16, encoder)?;
                }
                if let Some(planes) = predictive(rgba, w as usize, h as usize) {
                    Deepmap::Predictive(planes)
                        .try_replace(&mut out, start, w as u16, h as u16, encoder)?;
                }
            }
        } else if let Some(table) = indexed {
            Deepmap::Indexed(table).try_replace(&mut out, start, w as u16, h as u16, encoder)?;
        } else if deepmap && chunks == 1 && stride != w as usize * 4 {
            // The lossless stream has no row padding. Compact the last buffer in place.
            let row = w as usize * 4;
            let mut bgra = buffer;
            for y in 1..h as usize {
                bgra.copy_within(y * stride..y * stride + row, y * row);
            }
            bgra.truncate(row * h as usize);
            Deepmap::Lossless(bgra).try_replace(&mut out, start, w as u16, h as u16, encoder)?;
        }
        set_length(&mut out, 180, start)?;
        Ok(out)
    }
}
// Small icon rows share offsets only with the immediately preceding row.
fn icon_runs(data: &[u8], width: usize, stride: usize, pixel: usize) -> Vec<u8> {
    let height = data.len() / stride;
    let mut out = Vec::new();
    words(
        &mut out,
        &[if pixel == 2 { 3 } else { 4 }, width as u32, height as u32],
    );
    out.resize(12 + height * 4, 0);
    let mut previous = None;
    let mut offset = 0u32;
    for (y, padded) in data.chunks_exact(stride).enumerate() {
        let row = &padded[..width * pixel];
        if previous != Some(row) {
            previous = Some(row);
            offset = out.len() as u32;
            let mut literal = 0;
            let mut i = 0;
            while i < row.len() {
                let value = &row[i..i + pixel];
                let mut end = i + pixel;
                while end < row.len() && &row[end..end + pixel] == value {
                    end += pixel;
                }
                if end - i > pixel + 8 {
                    if literal < i {
                        words(&mut out, &[((i - literal) / pixel) as u32]);
                        out.extend(&row[literal..i]);
                    }
                    words(&mut out, &[0x8000_0000 | ((end - i) / pixel) as u32]);
                    out.extend(value);
                    literal = end;
                }
                i = end;
            }
            if literal < i {
                words(&mut out, &[((i - literal) / pixel) as u32]);
                out.extend(&row[literal..i]);
            }
        }
        out[12 + y * 4..16 + y * 4].copy_from_slice(&offset.to_le_bytes());
    }
    out
}
// Deepmap2 indexed BGRA uses tightly packed rows, unlike the padded CSI bitmap.
#[derive(Default)]
struct Palette {
    entries: std::collections::HashMap<[u8; 4], u8>,
    plane: Vec<u8>,
    alpha: Option<Vec<u8>>,
}
impl Palette {
    // palette-img has an ARGB table followed by independently word-aligned
    // rows. Pack indices high bits first in each little-endian word.
    fn try_packed(
        self,
        out: &mut Vec<u8>,
        start: usize,
        width: usize,
        encoder: &mut LzfseEncoder,
    ) -> Result<()> {
        let count = self.entries.len();
        let bits = match count {
            1..=2 => 1,
            3..=4 => 2,
            5..=16 => 4,
            _ => 8,
        };
        let mut bytes = Vec::new();
        words(&mut bytes, &[0xcafef00d, 1]);
        bytes.extend((count as u16).to_le_bytes());
        bytes.resize(10 + 4 * count, 0);
        for ([b, g, r, a], index) in self.entries {
            let pos = 10 + 4 * usize::from(index);
            bytes[pos..pos + 4].copy_from_slice(&[a, r, g, b]);
        }
        for row in self.plane.chunks_exact(width) {
            for group in row.chunks(16 / bits) {
                let mut word = 0u16;
                for (i, &index) in group.iter().enumerate() {
                    word |= u16::from(index) << (16 - (i + 1) * bits);
                }
                bytes.extend(word.to_le_bytes());
            }
        }
        let mut compressed = Vec::new();
        encoder.encode_bytes(&bytes, &mut compressed)?;

        if compressed.len() + 16 < out.len() - start {
            out.truncate(start);
            out.extend(b"MLEC");
            words(out, &[2, 8, compressed.len().try_into()?]);
            out.extend(compressed);
        }
        Ok(())
    }

    fn index(&mut self, color: [u8; 4]) -> Option<u8> {
        let next = self.entries.len();
        match self.entries.entry(color) {
            std::collections::hash_map::Entry::Occupied(e) => Some(*e.get()),
            std::collections::hash_map::Entry::Vacant(e) => {
                Some(*e.insert(u8::try_from(next).ok()?))
            }
        }
    }

    // Type 3 separates alpha when too many BGRA values share the same BGR.
    // Reindex earlier pixels in encounter order, independent of hash iteration.
    fn split_alpha(&mut self) {
        let mut colors = [[0; 4]; 256];
        for (color, i) in self.entries.drain() {
            colors[usize::from(i)] = color;
        }
        let mut remap = [0; 256];
        for (dst, [b, g, r, _]) in remap.iter_mut().zip(colors) {
            *dst = self.index([b, g, r, 0]).expect("at most 256 source colors");
        }
        let mut alpha = Vec::with_capacity(self.plane.len());
        for pixel in &mut self.plane {
            let i = usize::from(*pixel);
            alpha.push(colors[i][3]);
            *pixel = remap[i];
        }
        self.alpha = Some(alpha);
    }
    fn append(&mut self, data: &[u8], stride: usize, width: usize) -> bool {
        for row in data.chunks_exact(stride) {
            for &color in &row.as_chunks::<4>().0[..width] {
                if self.alpha.is_none() {
                    if let Some(i) = self.index(color) {
                        self.plane.push(i);
                        continue;
                    }
                    self.split_alpha();
                }
                let [b, g, r, a] = color;
                let Some(i) = self.index([b, g, r, 0]) else {
                    return false;
                };
                if let Some(alpha) = &mut self.alpha {
                    alpha.push(a);
                }
                self.plane.push(i);
            }
        }
        true
    }
}
// The inverse CoreUI transform doubles both chroma channels. Only use
// prediction when the integer transform is reversible for every pixel.
fn predictive(rgba: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let n = width * height;
    // Reject inexact transforms before allocating the predictor planes.
    if rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|&[r, g, b, _]| (u16::from(r) + 2 * u16::from(g) + u16::from(b)) % 4 != 0)
    {
        return None;
    }
    let mut planes = vec![0u8; (7 * n + height).next_multiple_of(16)];
    let (alpha, rest) = planes.split_at_mut(n);
    alpha.fill(255);
    let (modes, rest) = rest.split_at_mut(height);
    let (high, low) = rest.split_at_mut(3 * n);
    let mut previous = vec![[0i16; 3]; width];
    let mut current = vec![[0i16; 3]; width];
    for (y, row) in rgba.as_chunks::<4>().0.chunks_exact(width).enumerate() {
        let mut horizontal = 0u64;
        let mut vertical = 0u64;
        let mut left = [0i16; 3];
        for (x, &[r, g, b, _]) in row.iter().enumerate() {
            let (r, g, b) = (i16::from(r), i16::from(g), i16::from(b));
            let sum = r + b;
            let sample = [(g + sum / 2) / 2, (b - r) / 2, (g - sum / 2) / 2];
            for c in 0..3 {
                horizontal += u64::from(sample[c].abs_diff(left[c]));
                vertical += u64::from(sample[c].abs_diff(previous[x][c]));
            }
            current[x] = sample;
            left = sample;
        }
        modes[y] = if horizontal <= vertical { 2 } else { 3 };
        left = [0; 3];
        for (x, &sample) in current.iter().enumerate() {
            let base = if modes[y] == 2 { left } else { previous[x] };
            for c in 0..3 {
                let delta = sample[c] - base[c];
                let code = 2 * delta.unsigned_abs() + u16::from(delta < 0);
                let i = 3 * (y * width + x) + c;
                [high[i], low[i]] = code.to_be_bytes();
            }
            left = sample;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Some(planes)
}

// GA8 mode 2 stores alpha, one predictor per row, then the two residual planes.
fn gray_planes(samples: &[u8], w: usize, h: usize) -> Vec<u8> {
    let n = w * h;
    let mut planes = vec![0; (3 * n + h).next_multiple_of(16)];
    let (alpha, tail) = planes.split_at_mut(n);
    let (codes, tail) = tail.split_at_mut(h);
    let (hi, lo) = tail.split_at_mut(n);
    let costs: [f32; 256] = std::array::from_fn(|i| ((i + 1) as f32).ln());
    for y in 0..h {
        let mut totals = [0f32; 5];
        let predict = |x: usize| {
            let i = 2 * (y * w + x);
            let left = if x == 0 { 0 } else { samples[i - 2] };
            let up = if y == 0 { 0 } else { samples[i - 2 * w] };
            if x == 0 {
                return [0, up, 0, up, up];
            }
            let corner = if y == 0 { 0 } else { samples[i - 2 * w - 2] };
            let near = if up.abs_diff(corner) <= left.abs_diff(corner) {
                left
            } else {
                up
            };
            [
                0,
                near,
                left,
                up,
                ((u16::from(left) + u16::from(up) + 1) / 2) as u8,
            ]
        };
        for x in 0..w {
            for (sum, p) in totals.iter_mut().zip(predict(x)) {
                *sum += costs[samples[2 * (y * w + x)].abs_diff(p) as usize];
            }
        }
        let order = &[0usize, 2, 3, 4, 1][..if y == 0 { 2 } else { 5 }];
        let mode = *order
            .iter()
            .min_by(|&&a, &&b| totals[a].total_cmp(&totals[b]))
            .unwrap();
        codes[y] = mode as u8;
        for x in 0..w {
            let i = y * w + x;
            alpha[i] = samples[2 * i + 1];
            let delta = i16::from(samples[2 * i]) - i16::from(predict(x)[mode]);
            [hi[i], lo[i]] = (2 * delta.unsigned_abs() + u16::from(delta < 0)).to_be_bytes();
        }
    }
    planes
}

enum Deepmap {
    Gray(Vec<u8>),
    Legacy(Vec<u8>),
    Predictive(Vec<u8>),
    Indexed(Palette),
    Lossless(Vec<u8>),
}
impl Deepmap {
    fn try_replace(
        self,
        out: &mut Vec<u8>,
        start: usize,
        w: u16,
        h: u16,
        encoder: &mut LzfseEncoder,
    ) -> Result<()> {
        let legacy = matches!(self, Self::Legacy(_));
        let gray = matches!(self, Self::Gray(_));
        let (mode, palette, bytes) = match self {
            Self::Predictive(data) => (2, None, data),
            Self::Gray(data) => (3, None, data),
            Self::Legacy(data) | Self::Lossless(data) => (3, None, data),
            Self::Indexed(table) => {
                let (kind, bytes) = if let Some(mut alpha) = table.alpha {
                    alpha.extend_from_slice(&table.plane);
                    (3u16, alpha)
                } else {
                    (4u16, table.plane)
                };
                (4, Some((kind, table.entries)), bytes)
            }
        };
        let header = (if legacy { 44 } else { 48 })
            + palette
                .as_ref()
                .map_or(0, |(_, entries)| 4 + entries.len() * 4);
        if !gray && out.len() - start <= header {
            return Ok(());
        }
        let mut mode = mode;
        let mut compressed = Vec::new();
        if gray {
            // Short strips contain a raw LZVN payload. Larger strips keep
            // the complete LZFSE frame. Mode 1 has no length prefix.
            let mut strip = |input: &[u8]| -> Result<Option<Vec<u8>>> {
                let mut frame = Vec::new();
                encoder.encode_bytes(input, &mut frame)?;
                if input.len() < 4096 {
                    if !frame.starts_with(b"bvxn") {
                        return Ok(None);
                    }
                    let len = u32::from_le_bytes(frame[8..12].try_into()?) as usize;
                    ensure!(
                        frame.len() == len + 16 && frame.ends_with(b"bvx$"),
                        "Invalid LZVN frame"
                    );
                    frame.copy_within(12..12 + len, 0);
                    frame.truncate(len);
                }
                Ok(Some(frame))
            };
            let direct = strip(&bytes)?;
            let planes = gray_planes(&bytes, w.into(), h.into());
            let prediction = strip(&planes)?;
            let best = match (direct, prediction) {
                (Some(a), Some(b)) if a.len() < b.len() => Some((3, a)),
                (_, Some(b)) => Some((2, b)),
                (Some(a), None) => Some((3, a)),
                _ => None,
            };
            (mode, compressed) = best
                .filter(|(_, data)| data.len() + 4 < bytes.len())
                .unwrap_or((1, bytes));
        } else {
            encoder.encode_bytes(&bytes, &mut compressed)?;
            if header + compressed.len() >= out.len() - start || !compressed.starts_with(b"bvx2") {
                return Ok(());
            }
        }
        let size = header + compressed.len() - if mode == 1 { 4 } else { 0 };
        let flags = if gray {
            0
        } else {
            u32::from(out[start + 4] & 2)
        };
        out.truncate(start);
        out.extend(b"MLEC");
        words(
            out,
            &[
                flags,
                if legacy { 10 } else { 11 },
                (size - 16) as u32,
                if legacy { 5 } else { 1 },
                if gray { 2 } else { 4 },
                (size - 32) as u32,
                0,
            ],
        );
        out.extend(if legacy { b"dmap" } else { b"dmp2" });
        out.extend([mode, 1, 10, if gray { 2 } else { 4 }]);
        if !legacy {
            out.extend(w.to_le_bytes());
            out.extend(h.to_le_bytes());
        }
        if let Some((kind, entries)) = palette {
            out.extend((entries.len() as u16).to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.resize(start + header - 4, 0);
            for (color, i) in entries {
                let at = start + 48 + usize::from(i) * 4;
                out[at..at + 4].copy_from_slice(&color);
            }
        }
        if mode != 1 {
            words(out, &[compressed.len() as u32]);
        }
        out.extend(compressed);
        Ok(())
    }
}
enum Storage {
    Raw,
    Lzfse,
    Smallest,
}
fn raw_payload(out: &mut Vec<u8>, bytes: &[u8], storage: Storage) -> Result<()> {
    let start = out.len();
    out.extend(b"DWAR");
    let compressed = match storage {
        Storage::Raw => None,
        Storage::Lzfse => Some(lzfse::encode(bytes)),
        Storage::Smallest => Some(lzfse::encode(bytes)).filter(|c| c.len() < bytes.len()),
    };
    words(out, &[compressed.is_some().into(), 0]);
    out.extend_from_slice(compressed.as_deref().unwrap_or(bytes));
    set_length(out, start + 8, start + 12)?;
    set_length(out, 180, start)
}
fn set_length(data: &mut [u8], pos: usize, start: usize) -> Result<()> {
    let len = u32::try_from(data.len() - start)?;
    data[pos..pos + 4].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

pub fn color(name: &str, t: Traits, color: &Value, mac: bool) -> Result<Vec<u8>> {
    let mut out = Source {
        file: name,
        width: 0,
        height: 0,
        orientation: 1,
    }
    .header(0, 0, &[0; 4], 0, 1009, None);
    let start = out.len();
    out.extend(b"RLOC");
    if let Some(reference) = color["reference"].as_str() {
        let platform = color["platform"]
            .as_str()
            .unwrap_or(if mac { "osx" } else { "universal" });
        let value = metadata::system_color(reference, platform, t.appearance)?;
        ensure!(
            value.is_some() || !mac,
            "Unsupported system color {reference} for {platform}"
        );
        let (space, channels) = value.unwrap_or_else(|| {
            (
                2,
                vec![
                    if matches!(t.appearance, 1 | 3) {
                        1.
                    } else {
                        0.
                    },
                    1.,
                ],
            )
        });
        words(&mut out, &[1, space | 0x100, channels.len().try_into()?]);
        for v in channels {
            out.extend(v.to_le_bytes());
        }
        out.extend(b"RLOC");
        words(&mut out, &[1, reference.len().try_into()?]);
        out.extend(reference.as_bytes());
    } else {
        let space = match color["color-space"].as_str().unwrap_or("srgb") {
            "srgb" => 1,
            "gray-gamma-22" => 2,
            "display-p3" => 3,
            "extended-srgb" => 4,
            "extended-linear-srgb" => 5,
            "extended-gray" => 6,
            other => bail!("Unsupported color space {other}"),
        };
        let channels: &[&str] = if matches!(space, 2 | 6) {
            &["white", "alpha"]
        } else {
            &["red", "green", "blue", "alpha"]
        };
        words(&mut out, &[1, space, channels.len() as u32]);
        for &key in channels {
            let v = &color["components"][key];
            let x = if v.is_null() && key == "alpha" {
                1.0
            } else if let Some(s) = v.as_str() {
                let s = s.trim();
                if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    ensure!(
                        !h.is_empty() && h.len() <= 16,
                        "Invalid hexadecimal color component"
                    );
                    u64::from_str_radix(h, 16)? as f64 / ((1u128 << (4 * h.len())) - 1) as f64
                } else if s.contains('.') {
                    f64::from(s.parse::<f32>()?)
                } else {
                    f64::from(s.split(['e', 'E']).next().unwrap().parse::<i32>()?) / 255.0
                }
            } else {
                f64::from(
                    v.as_f64()
                        .with_context(|| format!("Missing {key} component of {name}"))?
                        as f32,
                )
            };
            ensure!(x.is_finite(), "Invalid {key} component of {name}");
            out.extend(x.to_le_bytes());
        }
    }
    set_length(&mut out, 180, start)?;
    Ok(out)
}

// CoreUI data layout 1000, raw payload and optional UTI TLV (1005).
pub fn raw_data(file: &str, bytes: &[u8], uti: Option<&str>) -> Result<Vec<u8>> {
    ensure!(
        !matches!(
            bytes.get(..4),
            Some(
                b"\xcf\xfa\xed\xfe"
                    | b"\xce\xfa\xed\xfe"
                    | b"\xfe\xed\xfa\xce"
                    | b"\xfe\xed\xfa\xcf"
                    | b"\xca\xfe\xba\xbe"
                    | b"\xca\xfe\xba\xbf"
            )
        ),
        "Mach-O files cannot be data assets"
    );
    let src = Source {
        file: "CoreStructuredImage",
        width: 0,
        height: 0,
        orientation: 1,
    };
    let mut out = src.header(0, 100, b"ATAD", 0, 1000, None);
    {
        let inferred;
        let s = match uti {
            Some(value) => value,
            None => {
                inferred = metadata::data_type(file);
                &inferred
            }
        };
        ensure!(!s.is_empty() && !s.contains('\0'), "Invalid UTI");
        let n = u32::try_from(s.len() + 1)?;
        out.truncate(200);
        words(&mut out, &[1005, n + 8, n, 0]);
        out.extend(s.as_bytes());
        out.push(0);
        words(&mut out, &[1006, 4, 1]);
        set_length(&mut out, 168, 184)?;
    }
    let start = out.len();
    out.extend(b"DWAR");
    words(&mut out, &[0, bytes.len().try_into()?]);
    out.extend(bytes);
    set_length(&mut out, 180, start)?;
    Ok(out)
}
