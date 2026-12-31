use crate::{
    Args,
    car::{self, Catalog, Source, Traits},
    heif,
};
use anyhow::{Context, Result, bail, ensure};
use image::{ImageDecoder, RgbaImage};
use moxcms::{ColorProfile, DataColorSpace, Layout};
use resvg::{tiny_skia, usvg};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "kebab-case")]
pub struct Entry {
    pub filename: Option<String>,
    cube_face: Option<String>,
    pixel_format: Option<String>,
    pub idiom: Option<String>,
    pub size: Option<String>,
    pub scale: Option<String>,
    platform: Option<String>,
    pub language_direction: Option<String>,
    pub extent: Option<String>,
    pub orientation: Option<String>,
    pub minimum_system_version: Option<String>,
    pub appearances: Vec<Value>,
    pub display_gamut: Option<String>,
    color_space: Option<String>,
    pub color: Option<Value>,
    #[serde(alias = "universial-type-identifier")]
    universal_type_identifier: Option<String>,
    template_rendering_intent: Option<car::Intent>,
    resizing: Option<Value>,
    alignment_insets: Option<Value>,
    pub locale: Option<String>,
    width_class: Option<String>,
    height_class: Option<String>,
    compression_type: Option<String>,
    memory: Option<String>,
    graphics_feature_set: Option<String>,
}
impl Entry {
    fn desktop_slot(&self) -> bool {
        matches!(
            self.platform.as_deref(),
            None | Some("macos" | "macosx" | "osx")
        ) && matches!(self.idiom.as_deref(), None | Some("universal" | "mac"))
            && self.scale.as_deref() != Some("3x")
    }
    pub fn traits(&self) -> Result<Traits> {
        let t = self.rendition_traits()?;
        ensure!(
            t.astc.is_none()
                && t.width_class == 0
                && t.height_class == 0
                && t.memory == 0
                && t.graphics == 0
                && self.locale.is_none()
                && self.resizing.is_none()
                && self.alignment_insets.is_none(),
            "Size, locale, resizing, alignment and hardware selectors require a CAR rendition for {}",
            self.filename.as_deref().unwrap_or("asset")
        );
        Ok(t)
    }

    fn rendition_traits(&self) -> Result<Traits> {
        let astc = match self.compression_type.as_deref() {
            None | Some("lossless" | "automatic" | "lossy") => None,
            Some("gpu-optimized-best") => Some(car::texture::Footprint::Best),
            Some("gpu-optimized-smallest") => Some(car::texture::Footprint::Smallest),
            Some(other) => bail!(
                "Unsupported compression-type {other} for {}",
                self.filename.as_deref().unwrap_or("asset")
            ),
        };
        let device = match self.idiom.as_deref().unwrap_or("universal") {
            "iphone" => 1,
            "car" | "carplay" => 4,
            "ipad" => 2,
            "ios-marketing" => 6,
            "mac" => 7,
            "universal" => 0,
            x => bail!("Unsupported idiom {x}"),
        };
        let scale = match self.scale.as_deref() {
            None => 0,
            Some("1x") => 1,
            Some("2x") => 2,
            Some("3x") => 3,
            Some(x) => bail!("Invalid scale {x}"),
        };
        let gamut = match self.display_gamut.as_deref() {
            None | Some("sRGB" | "srgb") => 0,
            Some("display-P3" | "display-p3") => 1,
            Some(x) => bail!("Unsupported gamut {x}"),
        };
        let mut appearance = 0;
        let mut contrast = false;
        for a in &self.appearances {
            match (a["appearance"].as_str(), a["value"].as_str()) {
                (Some("luminosity"), Some("tinted")) => appearance = car::TINTED,
                (Some("luminosity"), Some("dark")) => appearance = 1,
                (Some("luminosity"), Some("light")) => appearance = 4,
                (Some("contrast"), Some("high")) => contrast = true,
                (_, Some("any" | "normal")) => {}
                _ => bail!("Unsupported appearance {a}"),
            }
        }
        ensure!(
            !contrast || appearance != car::TINTED,
            "Tinted icons do not support high contrast"
        );
        if contrast {
            appearance = if appearance == 4 { 5 } else { appearance + 2 };
        }
        // CoreUI reserves zero for an unspecified selector. Memory IDs follow
        // introduction order, so 4GB precedes 3GB.
        let selector = |key: &str, value: &Option<String>, options: &[&str]| -> Result<u16> {
            let Some(value) = value else { return Ok(0) };
            options
                .iter()
                .position(|&s| s == value)
                .map(|i| i as u16 + 1)
                .with_context(|| {
                    format!(
                        "Unsupported {key} {value} for {}",
                        self.filename.as_deref().unwrap_or("asset")
                    )
                })
        };
        let classes = ["compact", "regular"];
        Ok(Traits {
            astc,
            width_class: selector("width-class", &self.width_class, &classes)?,
            height_class: selector("height-class", &self.height_class, &classes)?,
            memory: match self.memory.as_deref() {
                Some("6GB") => 6,
                Some("8GB") => 8,
                _ => selector("memory", &self.memory, &["1GB", "2GB", "4GB", "3GB"])?,
            },
            graphics: selector(
                "graphics-feature-set",
                &self.graphics_feature_set,
                &[
                    "metal1v2", "metal2v2", "metal3v1", "metal3v2", "metal4v1", "metal5v1",
                ],
            )?,
            scale,
            device,
            gamut,
            appearance,
            direction: match self.language_direction.as_deref() {
                None => 0,
                Some("left-to-right") => 5,
                Some("right-to-left") => 4,
                Some(s) => bail!("Unknown language direction {s}"),
            },
            ..Default::default()
        })
    }
}
fn vector(entry: &Entry) -> bool {
    entry
        .filename
        .as_deref()
        .and_then(|f| f.rsplit_once('.'))
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf") || ext.eq_ignore_ascii_case("svg"))
}

#[derive(Default)]
struct Variant {
    sources: [Option<usize>; 3],
    raster: [bool; 3],
}

#[derive(Default, Clone)]
struct ImagePlan {
    source: Option<(u16, u16)>,
    scales: Vec<u16>,
}

// Partition before decoding. Explicit bitmaps own their scale. An explicit
// 1x vector supersedes an unscaled vector regardless of catalog order.
fn plan_images(
    values: &[(&Entry, Traits)],
    preserve: bool,
    profile: Option<crate::device::Profile>,
    mac: bool,
) -> Vec<ImagePlan> {
    let mut groups = HashMap::<Traits, Variant>::new();
    let mut plans = vec![ImagePlan::default(); values.len()];
    for (i, (entry, t)) in values.iter().enumerate() {
        let group = groups
            .entry(Traits {
                scale: 0,
                astc: None,
                ..*t
            })
            .or_default();
        let slot = usize::from(t.scale.max(1) - 1);
        if vector(entry) {
            if t.scale != 0 || group.sources[slot].is_none() {
                group.sources[slot] = Some(i);
            }
        } else {
            group.raster[slot] = true;
        }
    }
    for group in groups.into_values() {
        let Some(highest) = group.sources.iter().rev().flatten().next().copied() else {
            continue;
        };
        if preserve {
            for (slot, source) in group.sources.iter().enumerate() {
                if let Some(i) = source {
                    plans[*i].source = Some((slot as u16 + 1, car::VECTOR));
                }
            }
        } else {
            plans[highest].source = Some((0, car::IMAGE));
        }
        for (slot, taken) in group.raster.iter().enumerate() {
            let scale = slot as u16 + 1;
            if *taken || profile.is_some_and(|p| p.scale != scale) || mac && scale > 2 {
                continue;
            }
            let i = group.sources[slot].or(group.sources[0]).unwrap_or(highest);
            plans[i].scales.push(scale);
        }
    }
    plans
}

// Keep independent appearances, languages, directions and size classes.
// Select before opening files so excluded variants need not be decodable.
fn thin(entries: &mut Vec<Entry>, profile: crate::device::Profile) -> Result<()> {
    let mut best = HashMap::new();
    let mut keep = vec![false; entries.len()];
    for (i, e) in entries.iter().enumerate() {
        if e.color.is_none() && e.filename.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        let t = e.rendition_traits()?;
        let memory = match t.memory {
            3 => 4,
            4 => 3,
            n => n,
        };
        if memory > profile.memory || t.graphics > profile.graphics || (t.gamut != 0 && !profile.p3)
        {
            continue;
        }
        // Unscaled sources can supply a vector rendition as well as a bitmap.
        let key = (
            e.locale.as_deref(),
            t.appearance,
            t.direction,
            t.width_class,
            t.height_class,
            t.scale == 0,
            vector(e).then_some(t.scale),
        );
        let rank = (
            t.device != 0,
            t.scale == profile.scale,
            t.scale,
            t.gamut,
            memory,
            t.graphics,
        );
        let (score, indices) = best.entry(key).or_insert_with(|| (rank, Vec::new()));
        if rank > *score {
            indices.clear();
            *score = rank;
        }
        if rank == *score {
            indices.push(i);
        }
    }
    for (_, indices) in best.into_values() {
        for i in indices {
            keep[i] = true;
        }
    }
    let mut keep = keep.into_iter();
    entries.retain(|_| keep.next().unwrap());
    Ok(())
}
pub enum Kind {
    Icon,
    Launch,
    Atlas(Vec<Asset>),
    Stickers(Value),
    StickerIcon,
    Texture,
    Metal(Value),
    Mipmap,
    StandaloneMip(Value),
    RecognitionGroup,
    Recognition,
    Image,
    Color,
    Data,
    Symbol,
}
impl Kind {
    pub fn metadata_only(&self) -> bool {
        matches!(self, Self::Texture | Self::Mipmap | Self::RecognitionGroup)
    }
}
pub struct Asset {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub entries: Vec<Entry>,
    pub tags: Vec<String>,
    preserve_vector: bool,
    symbol_intent: u32,
    intent: car::Intent,
}
pub fn contents(dir: &Path) -> Result<Value> {
    let path = dir.join("Contents.json");
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Expected regular file {}",
        path.display()
    );
    let data = fs::read(&path)?;
    let value: Value = serde_json::from_slice(data.strip_prefix(&[239, 187, 191]).unwrap_or(&data))
        .with_context(|| path.display().to_string())?;
    ensure!(
        value.is_object(),
        "Expected JSON object in {}",
        path.display()
    );
    Ok(value)
}
const REFERENCE_OBJECT_GUIDANCE: &str = "Add the .referenceobject file to Copy Bundle Resources outside the catalog and load it with ARReferenceObject(archiveURL:) on iOS 27 or later";
pub fn load(
    dir: &Path,
    prefix: &str,
    args: &Args,
    assets: &mut Vec<Asset>,
    warnings: &mut Vec<crate::Diagnostic>,
) -> Result<()> {
    let mut files = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    files.sort_by_key(|e| e.file_name());
    for file in files {
        let path = file.path();
        if let Err(error) = load_entry(file, prefix, args, assets, warnings) {
            if error.downcast_ref::<crate::Location>().is_some() {
                return Err(error);
            }
            return Err(error.context(crate::Location::at(&path)));
        }
    }
    Ok(())
}
fn load_entry(
    file: fs::DirEntry,
    prefix: &str,
    args: &Args,
    assets: &mut Vec<Asset>,
    warnings: &mut Vec<crate::Diagnostic>,
) -> Result<()> {
    let path = file.path();
    let ty = file.file_type()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            file.metadata()?.file_attributes() & 0x400 == 0,
            "Unsupported reparse point {}",
            path.display()
        );
    }
    ensure!(
        !ty.is_symlink(),
        "Asset links are unsupported: {}",
        path.display()
    );
    if path.extension().is_some_and(|ext| ext == "referenceobject")
        && args.compile.is_some()
        && !args.print_asset_tag_combinations
    {
        bail!("{}: {REFERENCE_OBJECT_GUIDANCE}", path.display());
    }
    if !ty.is_dir() {
        return Ok(());
    }
    let folder = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Non-UTF8 asset name")?;
    if folder.starts_with('.') {
        return Ok(());
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if args.mac()
        && matches!(
            ext,
            "launchimage" | "stickerpack" | "stickersiconset" | "arresourcegroup"
        )
    {
        return Ok(());
    }
    if ext == "icon" {
        ensure!(prefix.is_empty(), "App icons cannot have namespaces");
        assets.push(composer(&path)?);
        return Ok(());
    }
    if ext == "iconset" && args.mac() {
        ensure!(prefix.is_empty(), "App icons cannot have namespaces");
        assets.push(iconset(&path)?);
        return Ok(());
    }
    let kind = match ext {
        "imageset" => Kind::Image,
        "colorset" => Kind::Color,
        "appiconset" => {
            ensure!(prefix.is_empty(), "App icons cannot have namespaces");
            Kind::Icon
        }
        "imagestack" | "brandassets" | "solidimagestack" | "complicationset" => return Ok(()),
        "symbolset" => Kind::Symbol,
        "dataset" => Kind::Data,
        "launchimage" => Kind::Launch,
        "stickerpack" => {
            ensure!(prefix.is_empty(), "Sticker packs cannot have a namespace");
            assets.push(Asset {
                name: path.file_stem().unwrap().to_str().unwrap().into(),
                kind: Kind::Stickers(contents(&path)?),
                path,
                entries: vec![],
                tags: vec![],
                preserve_vector: false,
                symbol_intent: 0,
                intent: car::Intent::Automatic,
            });
            return Ok(());
        }
        "stickersiconset" => Kind::StickerIcon,
        "spriteatlas" => {
            let mut sprites = vec![];
            let namespace = args.mac()
                && path.join("Contents.json").try_exists()?
                && contents(&path)?["properties"]["provides-namespace"] == true;
            let sprite_prefix = if namespace {
                format!("{prefix}{}/", path.file_stem().unwrap().to_str().unwrap())
            } else {
                prefix.to_owned()
            };
            load(&path, &sprite_prefix, args, &mut sprites, warnings)?;
            ensure!(
                sprites.iter().all(|s| matches!(s.kind, Kind::Image)),
                "Expected image sets in {}",
                path.display()
            );
            Kind::Atlas(sprites)
        }
        "textureset" | "cubetextureset" => Kind::Texture,
        "mipmapset" => Kind::Mipmap,
        "arresourcegroup" => Kind::RecognitionGroup,

        _ => {
            let namespace = path.join("Contents.json").exists()
                && contents(&path)?["properties"]["provides-namespace"] == true;
            let next = if namespace {
                format!("{prefix}{folder}/")
            } else {
                prefix.to_owned()
            };
            load(&path, &next, args, assets, warnings)?;
            return Ok(());
        }
    };
    if kind.metadata_only() && args.swift_compatibility && !args.print_asset_tag_combinations {
        if args.compile.is_some() {
            warnings.push(crate::Diagnostic {
                location: Some(crate::Location::at(&path).0),
                message: format!("Unsupported asset {} was skipped.", path.display()),
            });
        }
        return Ok(());
    }
    let mut json = if matches!(kind, Kind::Atlas(_)) && !path.join("Contents.json").try_exists()? {
        Value::Null
    } else {
        contents(&path)?
    };
    let name = format!("{prefix}{}", path.file_stem().unwrap().to_str().unwrap());
    let field = match kind {
        Kind::Color => "colors",
        Kind::Data => "data",
        Kind::Symbol => "symbols",
        Kind::Texture => "textures",
        Kind::Mipmap => "levels",
        Kind::RecognitionGroup => "resources",
        _ => "images",
    };
    let metadata_only = kind.metadata_only();
    if metadata_only && !json[field].is_array() {
        bail!("Unsupported or invalid {field} in {}", path.display());
    }
    if matches!(kind, Kind::Symbol) && json.get(field).is_none() {
        return Ok(());
    }
    let mut entries: Vec<Entry> = if matches!(kind, Kind::Atlas(_)) {
        vec![]
    } else {
        serde_json::from_value(json[field].take())
            .with_context(|| format!("Invalid {field} in {}", path.display()))?
    };
    if matches!(kind, Kind::Image) {
        for entry in &mut entries {
            if entry.compression_type.is_none() {
                entry.compression_type = json["properties"]
                    .get("compression-type")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()?;
            }
            if entry.color_space.is_none() {
                entry.color_space = json["properties"]
                    .get("color-space")
                    .map(|v| serde_json::from_value(v.clone()))
                    .transpose()?;
            }
        }
    }
    if matches!(kind, Kind::Image | Kind::Symbol) {
        entries.retain(|e| {
            if let Some(direction) = &e.language_direction
                && !matches!(direction.as_str(), "left-to-right" | "right-to-left")
            {
                warnings.push(crate::Diagnostic {
                    location: Some(crate::Location::at(&path).0),
                    message: format!("Skipping unknown language-direction {direction}"),
                });
                return false;
            }
            true
        });
    }
    let plain_direction = matches!(kind, Kind::Image)
        && entries.iter().any(|e| {
            e.language_direction.is_none()
                && (!args.mac() || e.desktop_slot())
                && match e.idiom.as_deref() {
                    None | Some("universal" | "iphone") => true,
                    Some("mac" | "ipad") => e.scale.as_deref() != Some("3x"),
                    Some("car" | "carplay") => e.scale.as_deref() != Some("1x"),
                    Some("watch") => {
                        matches!(e.scale.as_deref(), None | Some("2x")) && e.appearances.is_empty()
                    }
                    _ => false,
                }
        });
    let has_slots = !entries.is_empty();
    for language in entries.iter().filter_map(|e| e.locale.as_deref()) {
        ensure!(
            crate::valid_language(language),
            "Invalid locale {language} in {}",
            path.display()
        );
    }
    entries.retain(|e| {
        if e.locale
            .as_deref()
            .is_some_and(|language| !args.includes_language(language))
        {
            return false;
        }
        if args.mac() {
            return e.desktop_slot();
        }
        match e.platform.as_deref() {
            Some("macos" | "tvos" | "watchos" | "visionos") => return false,
            Some(p) if p != "ios" => return metadata_only,
            _ => {}
        }
        match e.idiom.as_deref() {
            None | Some("universal") => true,
            Some("iphone") => args.device("iphone"),
            Some("ipad") => {
                args.device("ipad")
                    && !(matches!(kind, Kind::Image) && e.scale.as_deref() == Some("3x"))
            }
            Some("car" | "carplay") => {
                matches!(kind, Kind::Image | Kind::Color)
                    && (args.target_device.is_empty()
                        || args.target_device.iter().any(|d| d == "car")
                        || args.device("iphone") && args.device("ipad"))
                    && e.scale.as_deref() != Some("1x")
            }
            Some("ios-marketing") => matches!(kind, Kind::Icon),
            Some("mac" | "tv" | "watch" | "vision") => false,
            _ => metadata_only,
        }
    });
    if args.mac() && matches!(kind, Kind::Mipmap) {
        // A mipmap set is a texture component. Desktop actool produces no
        // rendition for a mipmap set outside a texture or cube texture set.
        return Ok(());
    }
    if args.mac() && matches!(kind, Kind::Texture) {
        entries.retain(|e| e.memory.is_none() && e.graphics_feature_set.is_none());
        let desktop_faces = entries
            .iter()
            .filter(|e| {
                e.idiom.as_deref() == Some("mac")
                    && e.filename.as_deref().is_some_and(|f| !f.is_empty())
            })
            .map(|e| e.cube_face.clone())
            .collect::<HashSet<_>>();
        entries
            .retain(|e| e.idiom.as_deref() == Some("mac") || !desktop_faces.contains(&e.cube_face));
        for entry in &mut entries {
            entry.idiom = None;
        }
        if has_slots && entries.is_empty() {
            return Ok(());
        }
    }
    if plain_direction {
        for entry in &mut entries {
            entry.language_direction = None;
        }
    }
    if let Some(profile) = args.profile
        && matches!(kind, Kind::Image | Kind::Color | Kind::Data | Kind::Texture)
    {
        thin(&mut entries, profile)?;
        if entries.is_empty() {
            return Ok(());
        }
    }
    if matches!(kind, Kind::RecognitionGroup)
        && args.compile.is_some()
        && !args.print_asset_tag_combinations
        && entries.iter().any(|e| {
            e.filename
                .as_deref()
                .is_some_and(|f| f.ends_with(".referenceobject"))
        })
    {
        bail!("{}: {REFERENCE_OBJECT_GUIDANCE}", path.display());
    }
    if metadata_only && has_slots && entries.is_empty() {
        return Ok(());
    }
    if args.mac() && matches!(kind, Kind::Icon) && has_slots && entries.is_empty() {
        return Ok(());
    }
    if matches!(kind, Kind::Image | Kind::Symbol)
        && !entries
            .iter()
            .any(|e| e.filename.as_ref().is_some_and(|s| !s.is_empty()))
    {
        return Ok(());
    }
    if matches!(kind, Kind::Color) && entries.is_empty() {
        return Ok(());
    }
    let kind = if matches!(kind, Kind::Texture)
        && !entries.is_empty()
        && entries.iter().all(|e| {
            e.filename
                .as_deref()
                .is_some_and(|s| s.ends_with(".mipmapset"))
        }) {
        Kind::Metal(json["properties"].clone())
    } else if matches!(kind, Kind::Mipmap)
        && !entries.is_empty()
        && entries
            .iter()
            .all(|e| matches!(e.idiom.as_deref(), None | Some("universal")))
    {
        Kind::StandaloneMip(json["properties"].clone())
    } else if matches!(kind, Kind::RecognitionGroup)
        && !entries.is_empty()
        && entries.iter().all(|e| {
            matches!(e.idiom.as_deref(), None | Some("universal"))
                && e.filename.as_deref().is_some_and(|s| {
                    s.ends_with(".arreferenceimage")
                        || s.ends_with(".arimageset")
                        || s.ends_with(".arobject")
                })
        })
    {
        Kind::Recognition
    } else {
        kind
    };
    assets.push(Asset {
        name,
        path,
        kind,
        entries,
        intent: json["properties"]
            .get("template-rendering-intent")
            .or_else(|| json["info"].get("template-rendering-intent"))
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?
            .unwrap_or_default(),
        symbol_intent: match json["properties"]["symbol-rendering-intent"].as_str() {
            Some("template") => 1,
            Some("multicolor") => 2,
            Some("hierarchical") => 3,
            Some("palette") => 4,
            _ => 0,
        },
        preserve_vector: json["properties"]["preserves-vector-representation"] == true,
        tags: json["properties"]
            .get("on-demand-resource-tags")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?
            .unwrap_or_default(),
    });
    Ok(())
}
pub fn composer(path: &Path) -> Result<Asset> {
    let name = path
        .file_stem()
        .and_then(|n| n.to_str())
        .context("Invalid icon name")?;
    ensure!(
        path.symlink_metadata()?.is_dir() && path.join("icon.json").symlink_metadata()?.is_file(),
        "Expected an Icon Composer package with icon.json"
    );
    Ok(Asset {
        name: name.into(),
        path: path.into(),
        kind: Kind::Icon,
        entries: vec![],
        tags: vec![],
        preserve_vector: false,
        symbol_intent: 0,
        intent: car::Intent::Automatic,
    })
}
pub fn iconset(path: &Path) -> Result<Asset> {
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "Expected an iconset directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            path.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "Unsupported iconset reparse point {}",
            path.display()
        );
    }
    let name = path
        .file_stem()
        .and_then(|n| n.to_str())
        .context("Invalid iconset name")?;
    let mut entries = Vec::new();
    for file in fs::read_dir(path)? {
        let file = file?;
        let filename = file.file_name();
        let filename = filename.to_str().context("Invalid iconset filename")?;
        if filename.starts_with('.') {
            continue;
        }
        let slot = filename
            .strip_prefix("icon_")
            .and_then(|s| s.strip_suffix(".png"))
            .with_context(|| format!("Invalid iconset filename {filename}"))?;
        let (size, scale) = slot.strip_suffix("@2x").map_or((slot, "1x"), |s| (s, "2x"));
        entries.push(Entry {
            filename: Some(filename.into()),
            idiom: Some("mac".into()),
            size: Some(size.into()),
            scale: Some(scale.into()),
            ..Default::default()
        });
    }
    Ok(Asset {
        name: name.into(),
        path: path.into(),
        kind: Kind::Icon,
        entries,
        tags: vec![],
        preserve_vector: false,
        symbol_intent: 0,
        intent: car::Intent::Automatic,
    })
}
pub fn child(dir: &Path, file: &str) -> Result<PathBuf> {
    ensure!(
        !file.is_empty() && !file.contains(['/', '\\', ':']) && file != "." && file != "..",
        "Invalid asset filename {file}"
    );
    let path = dir.join(file);
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            path.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "Invalid asset link {file}"
        );
    }
    Ok(path)
}
pub fn read(dir: &Path, file: &str) -> Result<Vec<u8>> {
    let path = child(dir, file)?;
    ensure!(
        path.symlink_metadata()
            .with_context(|| path.display().to_string())?
            .is_file(),
        "Expected regular file {}",
        path.display()
    );
    Ok(fs::read(path)?)
}
impl Asset {
    pub fn intent_for(&self, entry: &Entry) -> car::Intent {
        entry.template_rendering_intent.unwrap_or(self.intent)
    }
    pub fn compile(&self, args: &Args, car: &mut Catalog) -> Result<()> {
        if matches!(self.kind, Kind::Recognition) {
            return car.recognition_group(self);
        }
        if let Kind::StandaloneMip(properties) = &self.kind {
            return car.texture(
                &self.name,
                &[(
                    Traits {
                        scale: 1,
                        ..Default::default()
                    },
                    vec![self.path.clone()],
                    None,
                )],
                properties,
                args.profile,
                args.mac(),
            );
        }
        if let Kind::Metal(properties) = &self.kind {
            let cube = self
                .path
                .extension()
                .is_some_and(|ext| ext == "cubetextureset");
            let mut slots = BTreeMap::new();
            for entry in &self.entries {
                let t = entry.rendition_traits()?;
                ensure!(
                    t == Traits {
                        device: t.device,
                        memory: t.memory,
                        graphics: t.graphics,
                        ..Default::default()
                    } && entry.locale.is_none()
                        && entry.resizing.is_none()
                        && entry.alignment_insets.is_none(),
                    "Unsupported texture selectors"
                );
                let faces = slots
                    .entry((t.device, t.memory, t.graphics))
                    .or_insert_with(BTreeMap::new);
                ensure!(
                    faces.insert(entry.cube_face.as_deref(), entry).is_none(),
                    "Duplicate texture face or slot {:?}",
                    entry.cube_face
                );
            }
            // Metal cube slices use positive then negative axes in X, Y, Z order.
            let order: &[Option<&str>] = if cube {
                &["x+", "x-", "y+", "y-", "z+", "z-"].map(Some)
            } else {
                &[None]
            };
            let mut variants = Vec::new();
            for ((device, memory, graphics), faces) in slots {
                let mut paths = Vec::with_capacity(order.len());
                let format = faces.values().next().unwrap().pixel_format.as_deref();
                ensure!(
                    faces.values().all(|e| e.pixel_format.as_deref() == format),
                    "Cube faces must use the same pixel format"
                );
                for face in order {
                    let entry = faces.get(face).with_context(|| {
                        format!("Missing texture face {}", face.unwrap_or("2D"))
                    })?;
                    let path = child(
                        &self.path,
                        entry
                            .filename
                            .as_deref()
                            .context("Expected mipmap filename")?,
                    )?;
                    ensure!(
                        path.symlink_metadata()?.is_dir(),
                        "Expected a mipmap directory"
                    );
                    paths.push(path);
                }
                ensure!(paths.len() == faces.len(), "Unknown cube face");
                variants.push((
                    Traits {
                        device,
                        memory,
                        graphics,
                        scale: 1,
                        ..Default::default()
                    },
                    paths,
                    format,
                ));
            }
            return car.texture(&self.name, &variants, properties, args.profile, args.mac());
        }
        let mut values = vec![];
        let mut pad = HashSet::new();
        for entry in &self.entries {
            if entry.color.is_none() && entry.filename.as_deref().is_none_or(str::is_empty) {
                continue;
            }
            let mut t = entry.rendition_traits()?;
            if let Some(locale) = &entry.locale {
                t.locale = car.locale(locale)?;
            }
            if t.astc.is_some() {
                ensure!(
                    matches!(self.kind, Kind::Image)
                        && entry
                            .filename
                            .as_deref()
                            .and_then(|f| f.rsplit_once('.'))
                            .is_some_and(|(_, ext)| matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "png" | "tif" | "tiff" | "jpg" | "jpeg"
                            )),
                    "GPU compression-type requires a PNG, TIFF or JPEG image set"
                );
                ensure!(
                    args.profile.is_none_or(|p| p.graphics >= 2),
                    "GPU compression-type requires an ASTC-capable target"
                );
            }
            if entry.resizing.is_some() || entry.alignment_insets.is_some() {
                ensure!(
                    matches!(self.kind, Kind::Image)
                        && entry
                            .filename
                            .as_deref()
                            .and_then(|s| s.rsplit('.').next())
                            .is_some_and(|s| matches!(
                                s.to_ascii_lowercase().as_str(),
                                "png" | "tif" | "tiff"
                            )),
                    "Use a PNG or TIFF image for resizing and alignment-insets"
                );
            }
            ensure!(
                t.appearance != car::TINTED,
                "Tinted appearance requires an app icon"
            );
            if t.device == 2 {
                pad.insert(Traits {
                    device: 0,
                    astc: None,
                    ..t
                });
            }
            values.push((entry, t));
        }
        if args.mac() {
            // Desktop CoreUI's rendition keys do not use a device idiom.
            // A Mac-specific slot takes precedence over its universal fallback.
            let desktop = values
                .iter()
                .filter(|(_, t)| t.device == 7)
                .map(|(_, t)| Traits {
                    device: 0,
                    astc: None,
                    ..*t
                })
                .collect::<HashSet<_>>();
            values
                .retain(|(_, t)| t.device == 7 || !desktop.contains(&Traits { astc: None, ..*t }));
            for (_, t) in &mut values {
                t.device = 0;
            }
        }
        let mirror = values.first().is_some_and(|(_, first)| {
            first.direction != 0
                && self
                    .entries
                    .iter()
                    .all(|e| e.language_direction == values[0].0.language_direction)
        });
        values
            .retain(|(_, t)| args.device("iphone") || !pad.contains(&Traits { astc: None, ..*t }));
        if matches!(self.kind, Kind::Image) {
            let mut covered = HashMap::<Traits, u8>::new();
            for (_, t) in &values {
                if matches!(t.device, 1 | 2 | 4) {
                    *covered.entry(Traits { device: 0, ..*t }).or_default() |= t.device as u8;
                }
            }
            values.retain(|(_, t)| t.device != 0 || covered.get(t) != Some(&7));
        }
        // An explicit wide-gamut slot takes priority over a derived one.
        let wide_slots: HashSet<_> = values
            .iter()
            .filter(|(_, t)| t.gamut == 1)
            .map(|(_, t)| Traits {
                gamut: 0,
                scale: t.scale.max(1),
                astc: None,
                ..*t
            })
            .collect();
        let plans = (matches!(self.kind, Kind::Image) && values.iter().any(|(e, _)| vector(e)))
            .then(|| plan_images(&values, self.preserve_vector, args.profile, args.mac()));
        for (index, (e, mut t)) in values.into_iter().enumerate() {
            match self.kind {
                Kind::Color => {
                    t.scale = 1;
                    car.add(
                        &self.name,
                        t,
                        car::COLOR,
                        car::color(
                            &self.name,
                            t,
                            e.color.as_ref().context("Missing color")?,
                            args.mac(),
                        )?,
                    );
                }
                Kind::Data => {
                    let file = e.filename.as_deref().context("Missing data filename")?;
                    let bytes = read(&self.path, file)?;
                    t.scale = 1;
                    if args.shared_sheets()
                        && file
                            .rsplit_once('.')
                            .is_some_and(|(_, e)| e.eq_ignore_ascii_case("png"))
                        && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    {
                        let (img, _) = decode_raster(&bytes, "png", 0)?;
                        car.data_pixels(&self.name, file, t, img);
                    }
                    let raw = car::raw_data(file, &bytes, e.universal_type_identifier.as_deref())?;
                    car.add(&self.name, t, car::IMAGE, raw);
                }
                Kind::Image | Kind::Symbol => {
                    let plan = plans.as_ref().map(|p| &p[index]);
                    // A plain vector occupies the scale-zero image key.
                    if matches!(self.kind, Kind::Image) && !vector(e) {
                        t.scale = t.scale.max(1);
                    }
                    if vector(e) && plan.is_some_and(|p| p.source.is_none() && p.scales.is_empty())
                    {
                        continue;
                    }
                    let file = e.filename.as_deref().context("Missing filename")?;
                    let data = read(&self.path, file)?;
                    let derive_wide = !wide_slots.contains(&t);
                    t.shared = args.shared_sheets();
                    t.lossless = e.compression_type.as_deref() == Some("lossless");
                    if matches!(self.kind, Kind::Image)
                        && t.astc.is_none()
                        && t.gamut == 0
                        && e.display_gamut.is_none()
                        && args.profile.is_none_or(|p| p.p3)
                        && derive_wide
                        && e.resizing.is_none()
                        && e.alignment_insets.is_none()
                        && !matches!(e.compression_type.as_deref(), Some("lossy"))
                    {
                        let ext = file.rsplit('.').next().unwrap().to_ascii_lowercase();
                        let p3 =
                            matches!(e.color_space.as_deref(), Some("display-p3" | "display-P3"));
                        let high = match ext.as_str() {
                            "png"
                                if p3
                                    || data.get(24) == Some(&16)
                                    || data.windows(4).any(|v| v == b"iCCP") =>
                            {
                                if let Some((wide, (width, height, orientation))) =
                                    png_extended(&data, p3, !args.shared_sheets())?
                                {
                                    car.wide_image(
                                        &self.name,
                                        &Source {
                                            file,
                                            width,
                                            height,
                                            orientation,
                                        },
                                        Traits {
                                            intent: self.intent_for(e),
                                            mirror,
                                            ..t
                                        },
                                        &wide,
                                        false,
                                        args.shared_sheets(),
                                    )?;
                                }
                                None
                            }
                            "tif" | "tiff" => {
                                let decoder =
                                    image::codecs::tiff::TiffDecoder::new(Cursor::new(&data))?;
                                if p3
                                    || decoder.color_type().bytes_per_pixel()
                                        > decoder.color_type().channel_count()
                                {
                                    Some(float_raster(decoder, true, p3)?)
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        };
                        if let Some((image, orientation)) = high {
                            let wide = Traits {
                                gamut: 1,
                                intent: self.intent_for(e),
                                ..t
                            };
                            let src = Source {
                                file,
                                width: image.width(),
                                height: image.height(),
                                orientation,
                            };
                            if let Some(pixels) = car::wide::Extended::from_pixels(
                                image.pixels().map(|p| p.0),
                                p3,
                                true,
                            )? {
                                car.wide_image(
                                    &self.name,
                                    &src,
                                    wide,
                                    &pixels,
                                    false,
                                    args.shared_sheets(),
                                )?;
                            }
                        }
                    }
                    t.mirror = mirror && matches!(self.kind, Kind::Image);
                    t.space = args.optimization.as_deref() == Some("space")
                        || (args.shared_sheets() && matches!(self.kind, Kind::Symbol));
                    if matches!(self.kind, Kind::Symbol)
                        && let Some(symbol) =
                            crate::glyph::Symbol::read(&data).with_context(|| file.to_owned())?
                    {
                        car.symbol(
                            &self.name,
                            file,
                            t,
                            &symbol,
                            self.symbol_intent,
                            mirror,
                            args.profile,
                            args.mac(),
                        )?;
                        continue;
                    }

                    t.intent = self.intent_for(e);
                    self.image(car, t, data, e, args, plan, derive_wide)
                        .with_context(|| file.to_owned())?;
                }
                Kind::Icon
                | Kind::Launch
                | Kind::Atlas(_)
                | Kind::Texture
                | Kind::Metal(_)
                | Kind::Mipmap
                | Kind::StandaloneMip(_)
                | Kind::RecognitionGroup
                | Kind::Recognition
                | Kind::Stickers(_)
                | Kind::StickerIcon => unreachable!(),
            }
        }
        Ok(())
    }
    fn image(
        &self,
        car: &mut Catalog,
        mut t: Traits,
        data: Vec<u8>,
        entry: &Entry,
        args: &Args,
        plan: Option<&ImagePlan>,
        derive_wide: bool,
    ) -> Result<()> {
        let file = entry.filename.as_deref().context("Missing filename")?;
        let symbol_scales: &[u16] = if args.mac() { &[1, 2] } else { &[1, 2, 3] };
        let scales = plan.map_or_else(
            || {
                args.profile
                    .as_ref()
                    .map_or(symbol_scales, |p| std::slice::from_ref(&p.scale))
            },
            |p| p.scales.as_slice(),
        );
        let declared = t.scale.max(1);
        let source = plan.map_or(Some((1, car::VECTOR)), |p| p.source);
        let ext = file.rsplit('.').next().unwrap().to_ascii_lowercase();
        t.keeps_vector = self.preserve_vector || plan.is_none() && ext == "svg";
        let color_space = match entry.color_space.as_deref() {
            None => t.gamut,
            Some("srgb" | "sRGB") => 0,
            Some("display-p3" | "display-P3") => 1,
            Some(value) => bail!("Unsupported image color-space {value}"),
        };
        let compression = entry.compression_type.as_deref();
        match ext.as_str() {
            "png" | "tif" | "tiff" | "jpeg" | "jpg"
                if t.astc.is_some()
                    || entry.color_space.is_some()
                    || !matches!(ext.as_str(), "jpeg" | "jpg") =>
            {
                if args.shared_sheets()
                    && t.astc.is_none()
                    && t.gamut == 0
                    && color_space == 0
                    && !matches!(compression, Some("automatic" | "lossy"))
                {
                    let (image, orientation) = match &args.cache {
                        Some(cache) => cache.decoded(&data, &ext)?,
                        None => shared_raster(&data, &ext)?,
                    };
                    let kind = if entry.resizing.is_some() || entry.alignment_insets.is_some() {
                        Some(car::sheets::classify(&image, false))
                    } else {
                        None
                    };
                    let (image, geometry) = car::geometry::prepare(
                        image,
                        entry.resizing.as_ref(),
                        entry.alignment_insets.as_ref(),
                    )?;
                    let src = Source {
                        file,
                        width: image.width(),
                        height: image.height(),
                        orientation,
                    };
                    if orientation == 1 {
                        return car.queue_image(
                            &self.name,
                            &src,
                            t,
                            &image,
                            false,
                            kind.map(|k| (geometry, k)),
                        );
                    }
                    let bytes = src.raster(
                        image,
                        t,
                        color_space,
                        compression,
                        &mut car.encoder,
                        geometry.as_ref(),
                    )?;
                    car.add(&self.name, t, car::IMAGE, bytes);
                    return Ok(());
                }
                let mut compile = || {
                    let (image, orientation) = decode_raster(&data, &ext, color_space)?;
                    let (image, geometry) = car::geometry::prepare(
                        image,
                        entry.resizing.as_ref(),
                        entry.alignment_insets.as_ref(),
                    )?;
                    let src = Source {
                        file,
                        width: image.width(),
                        height: image.height(),
                        orientation,
                    };
                    src.raster(
                        image,
                        t,
                        color_space,
                        compression,
                        &mut car.encoder,
                        geometry.as_ref(),
                    )
                };
                let bytes = match &args.cache {
                    Some(cache) => cache.raster(
                        file,
                        &data,
                        t,
                        (compression, color_space),
                        entry.resizing.as_ref(),
                        entry.alignment_insets.as_ref(),
                        compile,
                    )?,
                    None => compile()?,
                };
                car.add(&self.name, t, car::IMAGE, bytes);
            }
            "jpeg" | "jpg" | "heic" | "heif" | "avci" => {
                t.heif = matches!(ext.as_str(), "heic" | "heif" | "avci");
                let (width, height, orientation) = if t.heif {
                    heif::info(&data)?
                } else {
                    let mut decoder =
                        image::codecs::jpeg::JpegDecoder::new(Cursor::new(data.as_slice()))?;
                    let (w, h) = decoder.dimensions();
                    (w, h, decoder.orientation()?.to_exif().into())
                };
                let mut payload = data;
                if t.shared && !t.heif {
                    match car::jpeg::stored(&payload) {
                        Ok((normalized, ..)) => payload = normalized,
                        Err(reason) => eprintln!(
                            "warning: preserving JPEG {file} without metadata rewriting: {reason}"
                        ),
                    }
                }
                let bytes = Source {
                    file,
                    width,
                    height,
                    orientation,
                }
                .preserved(&payload, t, None)?;
                car.add(&self.name, t, car::IMAGE, bytes);
            }
            "svg" => {
                let drawing =
                    if t.shared && args.rasterizer.is_none() && matches!(self.kind, Kind::Image) {
                        car::drawing::presentation(&data)
                    } else {
                        None
                    };
                let tree = svg_tree(drawing.as_ref().map_or(data.as_slice(), |s| s.as_bytes()))?;
                let symbol = if matches!(self.kind, Kind::Symbol) {
                    eprintln!(
                        "warning: {file} is compiled as a static Regular-M image without dynamic symbol weights"
                    );
                    tree.node_by_id("Regular-M")
                        .or_else(|| tree.node_by_id("Regular-S"))
                        .or_else(|| tree.node_by_id("Regular-L"))
                } else {
                    None
                };
                if matches!(self.kind, Kind::Symbol) && tree.node_by_id("Symbols").is_some() {
                    ensure!(symbol.is_some(), "No regular symbol in {file}");
                }
                let mut src = Source {
                    file,
                    width: 0,
                    height: 0,
                    orientation: 1,
                };
                if symbol.is_none()
                    && let Some((scale, part)) = source
                {
                    t.scale = scale;
                    let bytes = src.preserved(&data, t, Some((b" GVS", 0)))?;
                    car.add(&self.name, t, part, bytes);
                }
                let (w, h) = if let Some(node) = symbol {
                    let bbox = node.abs_layer_bounding_box().context("Empty symbol")?;
                    (bbox.width().ceil(), bbox.height().ceil())
                } else {
                    (tree.size().width(), tree.size().height())
                };
                for &scale in scales {
                    t.scale = scale;
                    let factor = f32::from(scale);
                    src.width = (w * factor).ceil() as u32;
                    src.height = (h * factor).ceil() as u32;
                    dimensions(src.width, src.height)?;
                    let mut pix = tiny_skia::Pixmap::new(src.width, src.height)
                        .context("Invalid SVG size")?;
                    let transform = tiny_skia::Transform::from_scale(
                        src.width as f32 / w,
                        src.height as f32 / h,
                    );
                    if let Some(node) = symbol {
                        resvg::render_node(node, transform, &mut pix.as_mut())
                            .context("Cannot render symbol")?;
                    } else if let Some(render) = &args.rasterizer {
                        render(&data, src.width, src.height, pix.data_mut())?;
                    } else if !t.shared
                        || !car::drawing::render(
                            &tree,
                            &mut pix,
                            (f64::from(w * factor), f64::from(h * factor)),
                            None,
                        )
                    {
                        resvg::render(&tree, transform, &mut pix.as_mut());
                    }
                    if args.shared_sheets() && t.gamut == 0 && t.astc.is_none() {
                        let sw = (w * factor / f32::from(declared)).round() as u32;
                        let sh = (h * factor / f32::from(declared)).round() as u32;
                        let geometry = (sw != src.width || sh != src.height).then(|| {
                            car::geometry::Geometry {
                                layout: 12,
                                slices: vec![[0, src.height - sh, sw, sh]],
                                insets: [0; 4],
                                alignment_size: [src.width, src.height],
                            }
                        });
                        car.queue_image(
                            &self.name,
                            &src,
                            t,
                            pix.data(),
                            true,
                            Some((geometry, car::sheets::classify(pix.data(), true))),
                        )?;
                        continue;
                    }
                    let bytes = src.bitmap(pix.data(), t, true, &mut car.encoder, None)?;
                    car.add(&self.name, t, car::IMAGE, bytes);
                }
            }
            "pdf" => {
                let pdf = hayro::hayro_syntax::Pdf::new(data)
                    .map_err(|e| anyhow::anyhow!("Invalid PDF: {e:?}"))?;
                let pages = pdf.pages();
                ensure!(pages.len() == 1, "An image asset needs a single-page PDF");
                let raw = pdf.data().as_ref();
                let normalized = if t.shared {
                    match car::pdf::rewrite(raw) {
                        Ok(data) => Some(data),
                        Err(err) => {
                            eprintln!("warning: preserving original PDF {file}: {err}");
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some((scale, part)) = source {
                    t.scale = scale;
                    let src = Source {
                        file,
                        width: 0,
                        height: 0,
                        orientation: 1,
                    };
                    let bytes = src.preserved(
                        normalized.as_ref().map_or(raw, |v| v.0.as_slice()),
                        t,
                        Some((b" FDP", 0)),
                    )?;
                    car.add(&self.name, t, part, bytes);
                }
                let car::wide::PdfRasters {
                    corrected,
                    wide,
                    mixed_rgb,
                } = car::wide::pdf_rasters(pdf.data().as_ref())?;
                let parse = |bytes: Vec<u8>| {
                    hayro::hayro_syntax::Pdf::new(bytes)
                        .map_err(|e| anyhow::anyhow!("Cannot render profiled PDF: {e:?}"))
                };
                let corrected = corrected.map(parse).transpose()?;
                let page = corrected.as_ref().map_or(&pages[0], |pdf| &pdf.pages()[0]);
                let (w, h) = page.render_dimensions();
                let wide_pdf = wide
                    .filter(|_| {
                        derive_wide && args.shared_sheets() && t.gamut == 0 && t.astc.is_none()
                    })
                    .map(parse)
                    .transpose()?;
                let wide_cache = hayro::RenderCache::new();
                let cache = hayro::RenderCache::new();
                for &scale in scales {
                    t.scale = scale;
                    let factor = f32::from(scale) / f32::from(declared);
                    let (width, height) =
                        ((w * factor).round() as u32, (h * factor).round() as u32);
                    dimensions(width, height)?;
                    ensure!(
                        width <= 65535 && height <= 65535,
                        "PDF bitmap exceeds renderer limit"
                    );
                    if t.shared
                        && t.gamut == 0
                        && t.astc.is_none()
                        && let Some((_, page)) = &normalized
                        && let Some(bitmap) = page.render(width, height, f64::from(factor))
                    {
                        let src = Source {
                            file,
                            width,
                            height,
                            orientation: 1,
                        };
                        if derive_wide && let Some(image) = &bitmap.wide {
                            car.wide_image(&self.name, &src, t, image, true, true)?;
                        }
                        let rgba = &bitmap.pixels;
                        let kind = mixed_rgb
                            .then(|| (None, (rgba.chunks_exact(4).all(|p| p[3] == 255), false)));
                        car.queue_image(&self.name, &src, t, rgba, true, kind)?;
                        continue;
                    }
                    let settings = hayro::PixmapSettings {
                        // hayro truncates the canvas. Size it to the rounded
                        // dimensions selected above, including fractional PDF pages.
                        x_scale: (width as f32 / w).next_up(),
                        y_scale: (height as f32 / h).next_up(),
                        ..Default::default()
                    };
                    let pix = hayro::render(
                        page,
                        &cache,
                        &Default::default(),
                        &Default::default(),
                        &settings,
                    );
                    let src = Source {
                        file,
                        width,
                        height,
                        orientation: 1,
                    };
                    if args.shared_sheets() && t.gamut == 0 && t.astc.is_none() {
                        if let Some(pdf) = &wide_pdf {
                            let wide = hayro::render(
                                &pdf.pages()[0],
                                &wide_cache,
                                &Default::default(),
                                &Default::default(),
                                &settings,
                            );
                            let samples = wide.data_as_u8_slice().chunks_exact(4).map(|p| {
                                let a = f32::from(p[3]);
                                let rgb = |v: u8| f32::from(v) / a.max(1.);
                                [rgb(p[0]), rgb(p[1]), rgb(p[2]), a / 255.]
                            });
                            if let Some(image) =
                                car::wide::Extended::from_pixels(samples, true, false)?
                            {
                                car.wide_image(&self.name, &src, t, &image, true, true)?;
                            }
                        }
                        let rgba = pix.data_as_u8_slice();
                        // Different ICC primaries can give distinct chroma below
                        // one byte during compositing. Retain the RGB channels.
                        let kind = mixed_rgb
                            .then(|| (None, (rgba.chunks_exact(4).all(|p| p[3] == 255), false)));
                        car.queue_image(&self.name, &src, t, rgba, true, kind)?;
                        continue;
                    }
                    let bytes =
                        src.bitmap(pix.data_as_u8_slice(), t, true, &mut car.encoder, None)?;
                    car.add(&self.name, t, car::IMAGE, bytes);
                }
            }
            _ => bail!("Unsupported image format {ext}. Use PNG, TIFF, JPEG, HEIF, SVG or PDF."),
        }
        Ok(())
    }
}
pub fn dimensions(w: u32, h: u32) -> Result<()> {
    ensure!(
        w > 0 && h > 0 && u64::from(w).next_multiple_of(8) * u64::from(h) <= 67108864,
        "Invalid or oversized bitmap {w}x{h}"
    );
    Ok(())
}
pub fn png_extended(
    data: &[u8],
    explicit: bool,
    preserve_depth: bool,
) -> Result<Option<(car::wide::Extended, (u32, u32, u32))>> {
    if data.get(12..16) == Some(b"CgBI") {
        return Ok(None);
    }
    let mut decoder = image::codecs::png::PngDecoder::new(Cursor::new(data))?;
    let tagged = decoder
        .icc_profile()?
        .map(|icc| ColorProfile::new_from_slice(&icc))
        .transpose()?
        .is_some_and(|p| car::wide::display_p3(&p));
    if !explicit && !tagged && data.get(24) != Some(&16) {
        return Ok(None);
    }
    let (image, orientation) = float_raster(decoder, true, explicit || tagged)?;
    let pixels = car::wide::Extended::from_pixels(
        image.pixels().map(|p| p.0),
        explicit || tagged,
        explicit || (preserve_depth && data.get(24) == Some(&16)),
    )?;
    Ok(pixels.map(|p| (p, (image.width(), image.height(), orientation))))
}

pub fn png(data: &[u8]) -> Result<(RgbaImage, u32)> {
    if data.get(12..16) == Some(b"CgBI") {
        return Ok((crate::cgbi::decode(data)?, 1));
    }
    raster(
        image::codecs::png::PngDecoder::new(Cursor::new(data))?,
        None,
    )
}
pub(crate) fn shared_raster(data: &[u8], ext: &str) -> Result<(RgbaImage, u32)> {
    if ext == "png" && data.get(12..16) != Some(b"CgBI") {
        car::wide::shared_png(data)
    } else {
        decode_raster(data, ext, 0)
    }
}

pub fn decode_raster(data: &[u8], ext: &str, gamut: u16) -> Result<(RgbaImage, u32)> {
    if ext == "png" && data.get(12..16) == Some(b"CgBI") {
        return Ok((crate::cgbi::decode(data)?, 1));
    }
    if ext == "png" {
        raster(
            image::codecs::png::PngDecoder::new(Cursor::new(data))?,
            Some(gamut),
        )
    } else if matches!(ext, "jpg" | "jpeg") {
        raster(
            image::codecs::jpeg::JpegDecoder::new(Cursor::new(data))?,
            Some(gamut),
        )
    } else {
        raster(
            image::codecs::tiff::TiffDecoder::new(Cursor::new(data))?,
            Some(gamut),
        )
    }
}
pub fn texture_options(bytes: &[u8]) -> Result<heifer::Options> {
    let (w, h, _) = heif::info(bytes)?;
    dimensions(w, h)?;
    Ok(heifer::Options::new()
        .with_max_memory_bytes(512 * 1024 * 1024)
        .with_max_threads(1))
}
pub fn texture_image(bytes: &[u8], colors: bool) -> Result<RgbaImage> {
    if bytes.get(12..16) == Some(b"CgBI") {
        return crate::cgbi::decode(bytes);
    }
    if bytes.get(4..8) == Some(b"ftyp") {
        let options = texture_options(bytes)?;
        let rgba = if colors {
            heifer::decode_srgb_rgba8(bytes, &options)?
        } else {
            heifer::decode_rgba8(bytes, &options)?
        };
        dimensions(rgba.width, rgba.height)?;
        return RgbaImage::from_raw(rgba.width, rgba.height, rgba.data)
            .context("Invalid HEIF mipmap");
    }
    let gamut = colors.then_some(0);
    let (image, orientation) = match image::guess_format(bytes)? {
        image::ImageFormat::Png => raster(
            image::codecs::png::PngDecoder::new(Cursor::new(bytes))?,
            gamut,
        )?,
        image::ImageFormat::Jpeg => raster(
            image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes))?,
            gamut,
        )?,
        image::ImageFormat::Tiff => raster(
            image::codecs::tiff::TiffDecoder::new(Cursor::new(bytes))?,
            gamut,
        )?,
        _ => bail!("Use PNG, TIFF, JPEG or HEIF for a mipmap level"),
    };
    ensure!(
        orientation == 1,
        "Normalize the orientation of the texture source"
    );
    Ok(image)
}
pub fn float_raster(
    mut decoder: impl ImageDecoder,
    colors: bool,
    p3: bool,
) -> Result<(image::Rgba32FImage, u32)> {
    let (w, h) = decoder.dimensions();
    dimensions(w, h)?;
    let orientation = decoder.orientation()?.to_exif().into();
    let profile = if colors { decoder.icc_profile()? } else { None };
    let mut image = image::DynamicImage::from_decoder(decoder)?.into_rgba32f();
    if let Some(bytes) = profile {
        let source =
            ColorProfile::new_from_slice(&bytes).context("Invalid embedded ICC profile")?;
        let target = if p3 {
            ColorProfile::new_display_p3()
        } else {
            ColorProfile::new_srgb()
        };
        let layout = match source.color_space {
            DataColorSpace::Rgb => Layout::Rgba,
            DataColorSpace::Gray => Layout::GrayAlpha,
            _ => bail!("Unsupported floating point ICC profile"),
        };
        let transform =
            source.create_transform_f32(layout, &target, Layout::Rgba, Default::default())?;
        let mut row = Vec::with_capacity(w as usize * 4);
        for dst in image.chunks_exact_mut(w as usize * 4) {
            row.clear();
            if source.color_space == DataColorSpace::Gray {
                row.extend(dst.chunks_exact(4).flat_map(|p| [p[0], p[3]]));
            } else {
                row.extend_from_slice(dst)
            }
            transform.transform(&row, dst)?;
        }
    }
    ensure!(
        image.iter().all(|v| v.is_finite() && v.abs() <= 65504.),
        "Invalid floating point image sample"
    );
    Ok((image, orientation))
}
pub(crate) fn raster(
    mut decoder: impl ImageDecoder,
    gamut: Option<u16>,
) -> Result<(RgbaImage, u32)> {
    let (w, h) = decoder.dimensions();
    dimensions(w, h)?;
    let orientation = decoder.orientation()?.to_exif().into();
    let profile = if let Some(gamut) = gamut
        && let Some(bytes) = decoder.icc_profile()?
    {
        let source =
            ColorProfile::new_from_slice(&bytes).context("Invalid embedded ICC profile")?;
        let target = if gamut == 1 {
            ColorProfile::new_display_p3()
        } else {
            ColorProfile::new_srgb()
        };
        Some((source, target))
    } else {
        None
    };
    let image = image::DynamicImage::from_decoder(decoder)?;
    let Some((source, target)) = profile else {
        return Ok((image.into_rgba8(), orientation));
    };
    let gray = !image.color().has_color();
    let layout = match (source.color_space, gray) {
        (DataColorSpace::Rgb, false) => Layout::Rgba,
        (DataColorSpace::Gray, true) => Layout::GrayAlpha,
        _ => bail!(
            "Unsupported or mismatched ICC profile. Use RGB or grayscale pixels with a matching profile."
        ),
    };
    let transform = source
        .create_transform_8bit(layout, &target, Layout::Rgba, Default::default())
        .context("Cannot convert ICC profile")?;
    // Convert straight alpha before the CAR encoder premultiplies and pads each row.
    let mut rgba = image.into_rgba8();
    let mut row = vec![0; w as usize * if gray { 2 } else { 4 }];
    for dst in rgba.chunks_exact_mut(w as usize * 4) {
        if gray {
            for (p, q) in dst.chunks_exact(4).zip(row.chunks_exact_mut(2)) {
                q.copy_from_slice(&[p[0], p[3]]);
            }
        } else {
            row.copy_from_slice(dst);
        }
        transform.transform(&row, dst)?;
    }
    Ok((rgba, orientation))
}

pub fn svg_tree(data: &[u8]) -> Result<usvg::Tree> {
    static FONTS: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    let external = std::sync::atomic::AtomicBool::new(false);
    let resolvers = usvg::Resolvers {
        font: FONTS.get_or_init(usvg::FontdbResolver::system),
        image_href: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _, _| {
                external.store(true, std::sync::atomic::Ordering::Relaxed);
                None
            }),
            ..Default::default()
        },
    };
    let tree = usvg::Tree::from_data(data, &Default::default(), &resolvers)?;
    ensure!(
        !external.load(std::sync::atomic::Ordering::Relaxed),
        "Embed external SVG images as data URLs"
    );
    Ok(tree)
}
