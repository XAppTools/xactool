use crate::{
    Args, Outputs,
    assets::{self, Asset},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

fn sequence(path: &Path, doc: &Value) -> Result<Vec<u8>> {
    let frames = doc["frames"].as_array().context("Missing frames")?;
    let count = u32::try_from(frames.len())?;
    ensure!(count > 0, "Empty sticker sequence");
    let props = &doc["properties"];
    let repetitions = props
        .get("repetitions")
        .or_else(|| props.get("repetions"))
        .map(|v| v.as_u64().context("Invalid repetition count"))
        .transpose()?
        .unwrap_or(0);
    let plays = if repetitions == 0 {
        0
    } else {
        u32::try_from(repetitions)?
            .checked_add(1)
            .context("Too many repetitions")?
    };
    let duration = props["duration"].as_f64().context("Missing duration")?;
    let seconds = match props["duration-type"].as_str() {
        Some("fixed") => duration / f64::from(count),
        Some("fps") => 1. / duration,
        _ => bail!("Specify fixed or fps for duration-type"),
    };
    ensure!(
        (1. / 65535. ..=65535.).contains(&seconds),
        "Invalid frame delay"
    );
    let denominator = (65535. / seconds).floor().min(65535.) as u16;
    let numerator = (seconds * f64::from(denominator)).round() as u16;
    let decode = |frame: &Value| -> Result<image::RgbaImage> {
        let file = frame["filename"]
            .as_str()
            .context("Missing frame filename")?;
        let data = assets::read(path, file)?;
        Ok(assets::png(&data)?.0)
    };
    let first = decode(&frames[0])?;
    let (w, h) = first.dimensions();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_animated(count, plays)?;
    encoder.set_frame_delay(numerator, denominator)?;
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&first)?;
    for item in &frames[1..] {
        let frame = decode(item)?;
        ensure!(
            frame.dimensions() == (w, h),
            "Sticker frames must have identical dimensions"
        );
        writer.write_image_data(&frame)?;
    }
    writer.finish()?;
    Ok(bytes)
}

pub fn pack(
    args: &Args,
    asset: &Asset,
    spec: &Value,
    dir: &Path,
    outputs: &mut Outputs,
    info: &mut Value,
) -> Result<()> {
    ensure!(
        info.get("IMStickerPackPath").is_none(),
        "Expected one sticker pack per extension"
    );
    let prefix = args
        .sticker_pack_identifier_prefix
        .as_deref()
        .unwrap_or(&args.bundle_identifier);
    ensure!(
        !prefix.is_empty()
            && prefix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
        "Specify a sticker pack identifier prefix or bundle identifier"
    );
    let layout = match spec["properties"]["grid-size"]
        .as_str()
        .unwrap_or("regular")
    {
        "small" => "MSStickerSizeClassSmall",
        "regular" => "MSStickerSizeClassRegular",
        "large" => "MSStickerSizeClassLarge",
        s => bail!("Unknown sticker grid size {s}"),
    };
    let folder = format!("{}.stickerpack", asset.name);
    let out = dir.join(&folder);
    let mut items = Vec::new();
    let mut names = BTreeSet::new();
    for sticker in spec["stickers"].as_array().context("Missing stickers")? {
        let entry = sticker["filename"]
            .as_str()
            .context("Missing sticker filename")?;
        let path = assets::child(&asset.path, entry)?;
        ensure!(
            path.symlink_metadata()?.is_dir(),
            "Expected a sticker directory"
        );
        let doc = assets::contents(&path)?;
        let (file, bytes) = if let Some(stem) = entry.strip_suffix(".stickersequence") {
            (format!("{stem}.png"), sequence(&path, &doc)?)
        } else {
            ensure!(
                entry.ends_with(".sticker"),
                "Expected .sticker or .stickersequence"
            );
            let file = doc["properties"]["filename"]
                .as_str()
                .context("Missing sticker image")?;
            let bytes = assets::read(&path, file)?;
            let ext = file
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            match (ext.as_str(), image::guess_format(&bytes)?) {
                ("png" | "apng", image::ImageFormat::Png) => {
                    assets::png(&bytes)?;
                }
                ("jpg" | "jpeg", image::ImageFormat::Jpeg) => {
                    image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes))?;
                }
                ("gif", image::ImageFormat::Gif) => {}
                _ => bail!("Invalid sticker format for {file}"),
            }
            (file.to_string(), bytes)
        };
        ensure!(
            names.insert(file.to_lowercase()),
            "Duplicate sticker image {file}"
        );
        outputs.insert(out.join(&file), bytes);
        let mut item = json!({"IMStickerIdentifier":file});
        if let Some(label) = doc["properties"].get("accessibility-label") {
            item["IMStickerAccessibilityLabel"] = json!(
                label
                    .as_str()
                    .context("Expected a sticker accessibility-label string")?
            );
        }
        items.push(item);
    }
    ensure!(!items.is_empty(), "Empty sticker pack");
    let mut languages = std::collections::BTreeMap::new();
    for spec in &args.sticker_pack_strings_file {
        let mut parts = spec.splitn(3, ':');
        let (Some(pack), Some(language), Some(source)) = (parts.next(), parts.next(), parts.next())
        else {
            bail!("Expected --sticker-pack-strings-file PACK:LANGUAGE:PATH");
        };
        ensure!(
            !pack.is_empty() && !source.is_empty() && crate::valid_language(language),
            "Invalid sticker localization {spec}"
        );
        if pack != asset.name || !args.includes_language(language) {
            continue;
        }
        ensure!(
            languages
                .insert(language.to_ascii_lowercase(), language)
                .is_none(),
            "Duplicate sticker localization {language}"
        );
        let path = Path::new(source);
        ensure!(
            path.extension().is_some_and(|s| s == "strings")
                && path
                    .symlink_metadata()
                    .with_context(|| source.to_owned())?
                    .is_file(),
            "Expected a regular .strings file for {source}"
        );
        let target = out
            .join(format!("{language}.lproj"))
            .join(format!("{pack}.strings"));
        outputs.insert(
            target,
            std::fs::read(path).with_context(|| source.to_owned())?,
        );
    }
    if !languages.is_empty()
        && args.include_partial_info_plist_localizations.as_deref() != Some("NO")
    {
        info["CFBundleLocalizations"] = json!(languages.into_values().collect::<Vec<_>>());
    }
    let suffix: String = asset
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let id = if let Some(custom) = spec["properties"]["identifier"].as_str() {
        custom.to_owned()
    } else {
        format!("{prefix}.sticker-pack.{suffix}")
    };
    let plist = json!({"CFBundleIdentifier":id,"CFBundleName":asset.name,"CFBundlePackageType":"BUNDL","CFBundleVersion":"1","CFBundleShortVersionString":"1.0","IMStickers":items,"IMStickerPackLayout":layout});
    outputs.insert(out.join("Info.plist"), crate::xml(&plist)?);
    info["IMStickerPackPath"] = json!(folder);
    info["LSApplicationIsStickerProvider"] = json!(true);
    Ok(())
}

pub fn icons(
    args: &Args,
    asset: &Asset,
    dir: &Path,
    outputs: &mut Outputs,
    info: &mut Value,
) -> Result<()> {
    let host = args.stickers_icon_role.as_deref() == Some("host-app");
    ensure!(
        !asset.name.contains(['/', ':', '\\']),
        "Invalid sticker icon name"
    );
    let mut names = BTreeSet::new();
    for entry in &asset.entries {
        let Some(file) = entry.filename.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let (w, h) = entry
            .size
            .as_deref()
            .and_then(|s| s.split_once('x'))
            .context("Missing sticker icon size")?;
        let (w, h) = (w.parse::<f64>()?, h.parse::<f64>()?);
        if (w == h) != host {
            continue;
        }
        let scale = entry.traits()?.scale.max(1);
        let data = assets::read(&asset.path, file)?;
        let (image, _) = assets::png(&data)?;
        ensure!(
            image.dimensions()
                == (
                    (w * f64::from(scale)).round() as u32,
                    (h * f64::from(scale)).round() as u32
                ),
            "Wrong sticker icon size for {file}"
        );
        let base = format!("{}{w}x{h}", asset.name);
        let scale = if scale == 1 {
            String::new()
        } else {
            format!("@{scale}x")
        };
        let suffix = if host && entry.idiom.as_deref() == Some("ipad") {
            "~ipad"
        } else {
            ""
        };
        let dest = dir.join(format!("{base}{scale}{suffix}.png"));
        match outputs.entry(dest) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(data);
            }
            std::collections::btree_map::Entry::Occupied(slot) => {
                ensure!(slot.get() == &data, "Conflicting sticker icons")
            }
        }
        names.insert(base);
    }
    ensure!(!names.is_empty(), "No sticker icons for selected role");
    info["CFBundleIcons"]["CFBundlePrimaryIcon"]["CFBundleIconFiles"] = json!(names);
    if !host {
        info["MSMessagesExtensionStoreIconName"] = json!(asset.name);
    }
    Ok(())
}
