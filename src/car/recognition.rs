//! CoreUI recognition groups, reference images and ARKit tracking maps.
use super::{Catalog, IMAGE, Source, Traits, raw_payload, set_length, words};
use crate::{assets, heif};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io::{Cursor, Read},
    path::Path,
};

#[derive(Deserialize)]
struct Origin {
    rotation: [f32; 4],
    translation: [f32; 3],
    scale: Option<[f32; 3]>,
}
#[derive(Deserialize)]
struct Object {
    version: u32,
    content: String,
    #[serde(flatten)]
    origin: Origin,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Archive {
    version: u32,
    tracking_data_reference: String,
    reference_origin: Origin,
}

impl Origin {
    fn matrix(self) -> Result<[f32; 16]> {
        let [x, y, z, angle] = self.rotation;
        let [a, b, c] = self.translation;
        let [sx, sy, sz] = self.scale.unwrap_or([1.; 3]);
        let length = x.hypot(y).hypot(z);
        ensure!(
            length.is_finite() && (length > 0. || angle == 0.),
            "Invalid AR rotation axis"
        );
        let (x, y, z) = if length == 0. {
            (1., 0., 0.)
        } else {
            (x / length, y / length, z / length)
        };
        let (s, k) = angle.sin_cos();
        let d = 1. - k;
        // Column-major T * R * S. Rotation is an axis and an angle in radians.
        let m = [
            sx * (k + x * x * d),
            sx * (y * x * d + z * s),
            sx * (z * x * d - y * s),
            0.,
            sy * (x * y * d - z * s),
            sy * (k + y * y * d),
            sy * (z * y * d + x * s),
            0.,
            sz * (x * z * d + y * s),
            sz * (y * z * d - x * s),
            sz * (k + z * z * d),
            0.,
            a,
            b,
            c,
            1.,
        ];
        ensure!(
            m.iter().all(|v| v.is_finite()),
            "Invalid AR reference transform"
        );
        Ok(m)
    }
}

fn object(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    let (version, origin, content, bytes) = if meta.is_dir() {
        let spec: Object = serde_json::from_value(assets::contents(path)?["properties"].take())?;
        let data = assets::read(path, &spec.content)?;
        (spec.version, spec.origin, spec.content, data)
    } else {
        ensure!(meta.is_file(), "Expected an AR object directory or archive");
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
        let mut read = |name: &str, limit: u64| -> Result<Vec<u8>> {
            ensure!(
                !name.contains(['/', '\\', ':']) && name != "." && name != "..",
                "Invalid AR archive member {name}"
            );
            let entry = zip.by_name(name)?;
            let size = entry.size();
            ensure!(
                size > 0 && size <= limit,
                "Invalid AR archive entry size for {name}"
            );
            let mut data = Vec::new();
            entry.take(size + 1).read_to_end(&mut data)?;
            ensure!(
                data.len() as u64 == size,
                "Wrong AR archive entry size for {name}"
            );
            Ok(data)
        };
        let info: Archive = plist::from_reader(Cursor::new(read("Info.plist", 1 << 20)?))?;
        let data = read(&info.tracking_data_reference, 256 << 20)?;
        (
            info.version,
            info.reference_origin,
            info.tracking_data_reference,
            data,
        )
    };
    ensure!(
        version == 1 && !bytes.is_empty() && content.ends_with(".cv3dmap"),
        "Expected ARKit version 1 tracking data (.cv3dmap)"
    );
    let mut out = Source {
        file: &content,
        width: 0,
        height: 0,
        orientation: 1,
    }
    .header(0, 100, b"ATAD", 0, 1014, None);
    words(&mut out, &[1017, 68, 0]);
    words(&mut out, &origin.matrix()?.map(f32::to_bits));
    set_length(&mut out, 168, 184)?;
    let mut payload = version.to_le_bytes().to_vec();
    payload.extend(bytes);
    raw_payload(&mut out, &payload, super::Storage::Raw)?;
    Ok(out)
}

impl Catalog {
    pub fn recognition_group(&mut self, group: &assets::Asset) -> Result<()> {
        ensure!(
            !self.assets.contains_key(&group.name),
            "Duplicate AR group {}",
            group.name
        );
        let mut names = BTreeSet::new();
        for entry in &group.entries {
            ensure!(
                entry.traits()? == Traits::default(),
                "Unsupported AR resource selectors"
            );
            let file = entry
                .filename
                .as_deref()
                .context("Missing AR resource filename")?;
            let path = assets::child(&group.path, file)?;
            let stem = file
                .rsplit_once('.')
                .context("Missing AR resource extension")?
                .0;
            let name = format!("{}/{stem}", group.name);
            ensure!(
                !stem.is_empty() && !self.assets.contains_key(&name),
                "Invalid or duplicate AR resource {name}"
            );
            let mut traits = Traits {
                scale: 1,
                ..Default::default()
            };
            let (part, data) = if file.ends_with(".arobject") {
                (207, object(&path).with_context(|| file.to_owned())?)
            } else {
                ensure!(
                    path.symlink_metadata()?.is_dir(),
                    "Expected an AR reference image directory"
                );
                (
                    IMAGE,
                    self.reference_image(&path, &mut traits)
                        .with_context(|| file.to_owned())?,
                )
            };
            self.add(&name, traits, part, data);
            names.insert(name);
        }
        self.group_names(&group.name, names.iter().map(String::as_str).collect(), 206)
    }

    fn reference_image(&mut self, path: &Path, traits: &mut Traits) -> Result<Vec<u8>> {
        let doc = assets::contents(path)?;
        let [image] = doc["images"]
            .as_array()
            .context("Missing AR images")?
            .as_slice()
        else {
            bail!("Expected one AR reference image")
        };
        let file = image["filename"]
            .as_str()
            .context("Missing AR image filename")?;
        let props = &doc["properties"];
        let factor = match props
            .get("unit")
            .or_else(|| props.get("units"))
            .map(|v| v.as_str().context("Invalid AR width unit"))
            .transpose()?
        {
            None | Some("meters") => 1.,
            Some("centimeters") => 0.01,
            Some("inches") => 0.0254,
            Some("feet") => 0.3048,
            Some("yards") => 0.9144,
            Some(unit) => bail!("Unknown AR width unit {unit}"),
        };
        let width = props["width"].as_f64().context("Missing physical width")? * factor;
        let data = assets::read(path, file)?;
        let ext = file.rsplit('.').next().unwrap().to_ascii_lowercase();
        let (w, h, orientation, pixels) = match ext.as_str() {
            "heif" | "heic" | "avci" => {
                traits.heif = true;
                let (w, h, o) = heif::info(&data)?;
                (w, h, o, None)
            }
            "png" | "tiff" | "tif" | "jpg" | "jpeg" => {
                let (image, o) = assets::decode_raster(&data, &ext, 0)?;
                (image.width(), image.height(), o, Some(image))
            }
            _ => bail!("Use PNG, TIFF, JPEG or HEIF for an AR image"),
        };
        assets::dimensions(w, h)?;
        let (x, y) = if matches!(orientation, 5..=8) {
            (h, w)
        } else {
            (w, h)
        };
        let meters = [width as f32, (width * f64::from(y) / f64::from(x)) as f32];
        ensure!(
            meters.iter().all(|v| v.is_finite() && *v > 0.),
            "Invalid AR physical width"
        );
        let src = Source {
            file,
            width: w,
            height: h,
            orientation,
        };
        let (format, space) = if traits.heif {
            (b"FIEH", 0)
        } else {
            (b"BGRA", 1)
        };
        let mut out = src.header(traits.intent as u32, 100, format, space, 12, None);
        words(
            &mut out,
            &[1015, 12, 0, meters[0].to_bits(), meters[1].to_bits()],
        );
        set_length(&mut out, 168, 184)?;
        if let Some(image) = pixels {
            src.encode_bitmap(out, &image, *traits, false, &mut self.encoder)
        } else {
            raw_payload(&mut out, &data, super::Storage::Raw)?;
            Ok(out)
        }
    }
}
