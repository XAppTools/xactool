//! SpriteKit APPL version 1 atlases. Keep one pixel of edge extrusion per side.
use crate::{
    Outputs,
    assets::{self, Asset},
    car::{Catalog, Intent, Traits},
};
use anyhow::{Context, Result, bail, ensure};
use image::{ImageEncoder, RgbaImage, codecs::png::PngEncoder};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const LIMIT: u32 = 2000;
#[derive(Default)]
pub(crate) struct Page {
    pub sprites: Vec<Sprite>,
    row_x: u32,
    row_y: u32,
    pub width: u32,
    pub height: u32,
}
pub(crate) struct Sprite {
    pub name: String,
    pub file: String,
    pub img: RgbaImage,
    pub x: u32,
    pub y: u32,
    pub intent: Intent,
    pub direction: u16,
    pub mirror: bool,
    pub trim: Option<[u32; 4]>,
}

impl Page {
    pub fn render(&self) -> RgbaImage {
        let mut sheet = RgbaImage::new(self.width, self.height);
        for sprite in &self.sprites {
            let (img, x, top) = (&sprite.img, sprite.x, sprite.y);
            let (w, h) = img.dimensions();
            for y in 0..h + 2 {
                for i in 0..w + 2 {
                    sheet[(x - 1 + i, top - 1 + y)] = img[(i.clamp(1, w) - 1, y.clamp(1, h) - 1)];
                }
            }
        }
        sheet
    }
    fn write(self, path: String, dir: &Path, outputs: &mut Outputs) -> Result<Value> {
        let sheet = self.render();
        let mut subimages = vec![];
        for sprite in self.sprites {
            let (name, img, x, top) = (sprite.file, sprite.img, sprite.x, sprite.y);
            let (w, h) = img.dimensions();
            let opaque = img.pixels().all(|p| p[3] == 255);
            subimages.push(
                json!({"name":name,"aliases":[],"isFullyOpaque":opaque,"textureRotated":false,
                "spriteOffset":"{0, 0}","spriteSourceSize":format!("{{{w}, {h}}}"),
                "textureRect":format!("{{{{{x}, {top}}}, {{{w}, {h}}}}}")}),
            );
        }
        let mut data = vec![];
        PngEncoder::new(&mut data).write_image(
            &sheet,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
        )?;
        ensure!(
            outputs.insert(dir.join(&path), data).is_none(),
            "Duplicate atlas page {path}"
        );
        Ok(
            json!({"path":path,"size":format!("{{{}, {}}}",self.width,self.height),"subimages":subimages}),
        )
    }
}

pub fn compile(
    name: &str,
    sprites: &[Asset],
    dir: &Path,
    outputs: &mut Outputs,
    mut car: Option<&mut Catalog>,
    tree: bool,
    mac: bool,
) -> Result<()> {
    let native = car.is_some();
    let valid_name = |s: &str| {
        (native || !s.contains('/'))
            && s.split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.contains([':', '\\']))
    };
    ensure!(valid_name(name), "Invalid sprite atlas name");
    let dir = dir.join(format!("{name}.atlasc"));
    if !native && dir.try_exists()? {
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "Invalid atlas destination"
        );
    }
    let mut groups = BTreeMap::new();
    for sprite in sprites {
        ensure!(
            valid_name(&sprite.name),
            "Invalid sprite name {}",
            sprite.name
        );
        let mirror = sprite.entries.first().is_some_and(|first| {
            first.language_direction.is_some()
                && sprite
                    .entries
                    .iter()
                    .all(|e| e.language_direction == first.language_direction)
        });
        for entry in &sprite.entries {
            let Some(file) = entry.filename.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let t = entry.traits()?;
            ensure!(
                native || t.appearance == 0 && t.gamut == 0,
                "Unsupported sprite appearance or gamut for {file}"
            );
            let scale = t.scale.max(1);
            let group = groups
                .entry((scale, if mac { 0 } else { t.device }, t.appearance, t.gamut))
                .or_insert_with(BTreeMap::<_, (u16, _, _, _, _)>::new);
            let key = (t.direction, &sprite.name);
            if let Some((device, ..)) = group.get(&key) {
                ensure!(mac && *device != t.device, "Duplicate sprite slot {file}");
                if *device > t.device {
                    continue;
                }
            }
            group.insert(
                key,
                (
                    t.device,
                    &sprite.path,
                    file,
                    sprite.intent_for(entry),
                    mirror,
                ),
            );
        }
    }
    let mut images = vec![];
    if let Some(catalog) = car.as_deref_mut() {
        let names = groups
            .values()
            .flat_map(|group| group.keys().map(|(_, s)| s.as_str()))
            .collect();
        catalog.sprite_names(name, names)?;
    }
    for ((scale, device, appearance, gamut), entries) in groups {
        let traits = Traits {
            shared: tree,
            scale,
            device,
            appearance,
            gamut,
            ..Default::default()
        };
        let suffix = if scale == 1 {
            String::new()
        } else {
            format!("@{scale}x")
        };
        let idiom = match device {
            0 => "",
            1 => "~iphone",
            2 => "~ipad",
            _ => bail!("Invalid sprite device"),
        };
        let path = |n: usize| format!("{name}.{n}{suffix}{idiom}.png");
        let mut page = Page::default();
        let mut n = 1;
        let mut packed = Vec::new();
        let mut publish = |page: Page, n: usize| -> Result<()> {
            if let Some(catalog) = car.as_deref_mut() {
                catalog.sprite_page(
                    name,
                    page,
                    Traits {
                        page: (n - 1).try_into()?,
                        ..traits
                    },
                    mac,
                )?;
            } else {
                images.push(page.write(path(n), &dir, outputs)?);
            }
            Ok(())
        };
        for ((direction, sprite), (_, folder, file, intent, mirror)) in entries {
            let data = assets::read(folder, file)?;
            let ext = match image::guess_format(&data)? {
                image::ImageFormat::Png => "png",
                image::ImageFormat::Jpeg => "jpeg",
                image::ImageFormat::Tiff => "tiff",
                _ => bail!("Invalid sprite image {file}"),
            };
            let (mut image, _) = assets::decode_raster(&data, ext, gamut)?;
            let (w, h) = image.dimensions();
            ensure!(
                w > 0 && h > 0 && w <= LIMIT - 2 && h <= LIMIT - 2,
                "Invalid sprite dimensions for {file}"
            );
            let mut trim = None;
            if native {
                let (mut x, mut y, mut right, mut bottom) = (w, h, 0, 0);
                for (i, j, p) in image.enumerate_pixels() {
                    if p[3] != 0 {
                        x = x.min(i);
                        y = y.min(j);
                        right = right.max(i + 1);
                        bottom = bottom.max(j + 1);
                    }
                }
                if right == 0 {
                    (x, y, right, bottom) = (0, 0, 1, 1);
                }
                if (x, y, right, bottom) != (0, 0, w, h) {
                    trim = Some([w, h, x, y]);
                    image =
                        image::imageops::crop_imm(&image, x, y, right - x, bottom - y).to_image();
                }
            }
            if tree {
                packed.push(Sprite {
                    name: sprite.clone(),
                    file: file.into(),
                    direction,
                    mirror,
                    trim,
                    img: image,
                    x: 0,
                    y: 0,
                    intent,
                });
                continue;
            }
            let (sw, sh) = (image.width() + 2, image.height() + 2);
            // Start the next shelf inside the existing width. A wider sprite
            // gets a fresh page to avoid padding all preceding rows.
            if page.row_x + sw > LIMIT && sw <= page.width {
                page.row_y = page.height;
                page.row_x = 0;
            }
            if page.row_x + sw > LIMIT || page.row_y + sh > LIMIT {
                publish(page, n)?;
                page = Page::default();
                n += 1;
            }

            page.width = page.width.max(page.row_x + sw);
            page.height = page.height.max(page.row_y + sh);
            page.sprites.push(Sprite {
                name: sprite.clone(),
                file: if native {
                    file.to_owned()
                } else {
                    format!("{sprite}{suffix}{idiom}.png")
                },
                direction,
                mirror,
                trim,
                img: image,
                x: page.row_x + 1,
                y: page.row_y + 1,
                intent,
            });
            page.row_x += sw;
        }
        if tree {
            car.as_deref_mut()
                .context("Missing sprite catalog")?
                .sprite_tree(name, packed, traits, mac)?;
        } else {
            publish(page, n)?;
        }
    }
    if !images.is_empty() {
        let plist = crate::xml(&json!({"version":1,"format":"APPL","images":images}))?;
        ensure!(
            outputs
                .insert(dir.join(format!("{name}.plist")), plist)
                .is_none(),
            "Duplicate sprite atlas {name}"
        );
    }
    Ok(())
}
