use crate::{
    Outputs,
    assets::{self, Asset},
};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub fn version(value: &str) -> Result<[u32; 3], String> {
    let mut result = [0; 3];
    for (i, s) in value.split('.').enumerate() {
        if i >= 3 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("Invalid iOS version {value}"));
        }
        result[i] = s
            .parse()
            .map_err(|_| format!("Invalid iOS version {value}"))?;
    }
    Ok(result)
}

pub fn compile(
    asset: &Asset,
    dir: &Path,
    outputs: &mut Outputs,
    info: &mut Value,
    os: Option<[u32; 3]>,
) -> Result<()> {
    ensure!(
        !asset.name.contains(['/', '\\', ':']) && !asset.name.is_empty(),
        "Invalid launch image name"
    );
    let mut groups = [vec![], vec![]];
    for entry in &asset.entries {
        let Some(file) = entry.filename.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let version = entry.minimum_system_version.as_deref().unwrap_or("7.0");
        let minimum = self::version(version)
            .map_err(|_| anyhow::anyhow!("Invalid minimum-system-version for {file}"))?;
        if os.is_some_and(|current| current < minimum) {
            continue;
        }
        ensure!(
            matches!(
                entry.extent.as_deref(),
                None | Some("full-screen" | "regular")
            ),
            "Use a full-screen launch image for {file}"
        );
        let traits = entry.traits()?;
        ensure!(
            traits.appearance == 0 && traits.gamut == 0,
            "Unsupported launch appearance or gamut for {file}"
        );
        let family = match traits.device {
            1 => "iphone",
            2 => "ipad",
            _ => bail!("Specify iphone or ipad for {file}"),
        };
        let scale = u32::from(traits.scale.max(1));
        let data = assets::read(&asset.path, file)?;
        let (image, _) = assets::png(&data)?;
        let (w, h) = image.dimensions();
        let orientation = match entry.orientation.as_deref().unwrap_or("portrait") {
            "portrait" if w <= h => "Portrait",
            "landscape" if w >= h => "Landscape",
            _ => bail!("Invalid orientation for {file} ({w}x{h})"),
        };
        ensure!(w % scale == 0 && h % scale == 0, "Invalid scale for {file}");
        let (width, height) = (w.min(h) / scale, w.max(h) / scale);
        let name = format!(
            "{}-{family}-{orientation}-{width}x{height}-{version}",
            asset.name
        );
        let suffix = if scale == 1 {
            String::new()
        } else {
            format!("@{scale}x")
        };
        let dest = dir.join(format!("{name}{suffix}.png"));
        ensure!(
            outputs.insert(dest, data).is_none(),
            "Duplicate launch image slot for {file}"
        );
        let group = &mut groups[usize::from(traits.device - 1)];
        let value = json!({"UILaunchImageName":name,"UILaunchImageOrientation":orientation,"UILaunchImageSize":format!("{{{width}, {height}}}"),"UILaunchImageMinimumOSVersion":version});
        if !group.contains(&value) {
            group.push(value);
        }
    }
    ensure!(
        groups.iter().any(|g| !g.is_empty()),
        "No usable launch images"
    );
    for (key, group) in ["UILaunchImages", "UILaunchImages~ipad"]
        .into_iter()
        .zip(groups)
    {
        if !group.is_empty() {
            info[key] = Value::Array(group);
        }
    }
    Ok(())
}
