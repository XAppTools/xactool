mod assets;
mod atlas;
mod bom;
mod cache;
mod car;
mod cgbi;
mod composer;
mod device;
mod glyph;
mod heif;
mod icns;
mod icons;
mod launch;
mod names;
mod packs;
mod stickers;
#[cfg(feature = "swift")]
mod swift;
mod symbols;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Render exactly width x height premultiplied RGBA pixels, row-major.
pub type SvgRasterizer = Box<dyn Fn(&[u8], u32, u32, &mut [u8]) -> Result<()>>;

#[derive(Parser)]
#[command(about = "Compile Apple asset catalogs", disable_version_flag = true)]
struct Args {
    #[arg(long)]
    version: bool,
    #[arg(long)]
    compile: Option<PathBuf>,
    #[arg(long,default_value="iphoneos",value_parser=["iphoneos","iphonesimulator","ios","macosx"])]
    platform: String,
    #[arg(long)]
    minimum_deployment_target: Option<String>,
    #[arg(long)]
    target_device: Vec<String>,
    #[arg(long,default_value="xml1",value_parser=["xml1","binary1","human-readable-text"])]
    output_format: String,
    #[arg(long)]
    output_partial_info_plist: Option<PathBuf>,
    #[arg(long)]
    export_dependency_info: Option<PathBuf>,
    #[arg(long)]
    app_icon: Option<String>,
    #[arg(long)]
    launch_image: Option<String>,
    #[arg(long)]
    alternate_app_icon: Vec<String>,
    #[arg(long)]
    include_all_app_icons: bool,
    #[arg(long)]
    accent_color: Option<String>,
    #[arg(long)]
    widget_background_color: Option<String>,
    #[arg(long, default_value = "")]
    bundle_identifier: String,
    #[arg(long)]
    generate_swift_asset_symbols: Option<PathBuf>,
    #[arg(long)]
    generate_objc_asset_symbols: Option<PathBuf>,
    #[arg(long)]
    generate_asset_symbol_index: Option<PathBuf>,
    #[arg(long,value_parser=["YES","NO"])]
    generate_swift_asset_symbol_extensions: Option<String>,
    #[arg(long,value_parser=["YES","NO"])]
    generate_asset_symbol_backwards_deployment_support: Option<String>,
    #[arg(long,value_parser=["YES","NO"])]
    generate_asset_symbol_warnings: Option<String>,
    #[arg(long,value_parser=["AppKit","UIKit","SwiftUI"])]
    generate_asset_symbol_framework_support: Vec<String>,
    #[arg(long)]
    notices: bool,
    #[arg(long)]
    warnings: bool,
    #[arg(long)]
    errors: bool,
    #[arg(long)]
    compress_pngs: bool,
    #[arg(long)]
    skip_app_store_deployment: bool,
    #[arg(long)]
    target_name: Option<String>,
    #[arg(long)]
    development_region: Option<String>,
    #[arg(long,value_parser=["NO","YES"])]
    enable_on_demand_resources: Option<String>,
    #[arg(long)]
    asset_pack_output_specifications: Option<PathBuf>,
    #[arg(long)]
    include_sticker_content: bool,
    #[arg(long,value_parser=["host-app","extension"])]
    stickers_icon_role: Option<String>,
    #[arg(long)]
    sticker_pack_identifier_prefix: Option<String>,
    #[arg(long,value_parser=["time","space"])]
    optimization: Option<String>,
    #[arg(long,value_parser=["default","all","none"])]
    standalone_icon_behavior: Option<String>,
    #[arg(long)]
    print_asset_tag_combinations: bool,
    /// Use Swift AssetKit rules for icons, mixed modes and unsupported sets.
    #[arg(long)]
    swift_compatibility: bool,
    #[arg(long)]
    include_language: Vec<String>,
    #[arg(long, value_name = "PACK:LANGUAGE:PATH")]
    sticker_pack_strings_file: Vec<String>,
    #[arg(long, value_parser=["YES","NO"])]
    include_partial_info_plist_localizations: Option<String>,
    #[arg(long)]
    filter_for_thinning_device_configuration: Option<String>,
    #[arg(long)]
    filter_for_device_model: Option<String>,
    #[arg(long,value_parser=launch::version)]
    filter_for_device_os_version: Option<[u32; 3]>,
    #[arg(long, value_parser=["YES","NO"], default_value="YES")]
    generate_asset_symbol_errors: String,
    #[arg(long, hide = true)]
    ui_framework_family: Option<String>,
    /// Reuse compiled raster images and preserve unchanged output files.
    #[arg(long,value_parser=["YES","NO"])]
    enable_incremental_distill: Option<String>,
    #[arg(long, value_parser=["default","enabled","disabled","YES","NO"],default_value="default")]
    lightweight_asset_runtime_mode: String,
    #[arg(long, hide = true)]
    complication: Option<String>,
    #[arg(long, hide = true)]
    flattened_app_icon_path: Option<PathBuf>,
    #[arg(long, hide = true)]
    leaderboard_identifier_prefix: Option<String>,
    #[arg(long, hide = true)]
    leaderboard_set_identifier_prefix: Option<String>,
    #[arg(skip)]
    profile: Option<device::Profile>,
    #[arg(skip)]
    cache: Option<cache::Cache>,
    #[arg(skip)]
    rasterizer: Option<SvgRasterizer>,
    inputs: Vec<PathBuf>,
}
fn valid_language(language: &str) -> bool {
    language
        .split(['-', '_'])
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}
impl Args {
    fn mac(&self) -> bool {
        self.platform == "macosx"
    }
    fn includes_language(&self, language: &str) -> bool {
        self.include_language.is_empty()
            || self
                .include_language
                .iter()
                .any(|l| l.eq_ignore_ascii_case(language))
    }
    fn select_devices(&mut self) -> Result<()> {
        if self.mac() {
            ensure!(
                self.target_device.iter().all(|d| d == "mac"),
                "Use --target-device mac for macOS catalogs"
            );
            ensure!(
                self.filter_for_thinning_device_configuration.is_none()
                    && self.filter_for_device_model.is_none(),
                "iOS device model thinning is unavailable for macOS catalogs"
            );
            if let Some(target) = self.minimum_deployment_target.as_deref() {
                launch::version(target)
                    .map_err(|_| anyhow::anyhow!("Invalid macOS deployment target {target}"))?;
            }
            self.target_device = vec!["mac".into()];
            return Ok(());
        }
        self.target_device
            .retain(|d| matches!(d.as_str(), "iphone" | "ipad" | "car"));
        let Some(model) = self
            .filter_for_thinning_device_configuration
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.filter_for_device_model.as_deref())
        else {
            return Ok(());
        };
        let lower = model.to_ascii_lowercase();
        let family = ["iphone", "ipad"].into_iter().find(|f| {
            lower.strip_prefix(f).is_some_and(|s| {
                s.is_empty()
                    || s.split('-')
                        .next()
                        .and_then(|id| id.split_once(','))
                        .is_some_and(|(a, b)| {
                            [a, b]
                                .iter()
                                .all(|n| !n.is_empty() && n.bytes().all(|v| v.is_ascii_digit()))
                        })
            })
        });
        if let Some(family) = family {
            ensure!(
                self.device(family),
                "Device model {model} conflicts with --target-device"
            );
            self.profile = device::Profile::lookup(&lower).or_else(|| {
                lower
                    .split_once('-')
                    .and_then(|(base, _)| device::Profile::lookup(base))
            });
            self.target_device = vec![family.into()];
        }
        Ok(())
    }
    // Keep independently addressable bitmaps for single-family builds and time optimization.
    fn shared_sheets(&self) -> bool {
        self.optimization.as_deref() != Some("time")
            && self.target_device.iter().any(|d| d == "iphone")
            && self.target_device.iter().any(|d| d == "ipad")
    }
    fn device(&self, device: &str) -> bool {
        self.target_device.is_empty() || self.target_device.iter().any(|d| d == device)
    }
    fn deployment_target(&self) -> &str {
        self.minimum_deployment_target
            .as_deref()
            .unwrap_or(if self.mac() { "12.0" } else { "15.0" })
    }
}

#[derive(Debug)]
struct Location(PathBuf);
impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = &self.0;
        if let Some(root) = path.ancestors().skip(1).find(|p| {
            p.extension().is_some_and(|e| {
                e.eq_ignore_ascii_case("xcassets") || e.eq_ignore_ascii_case("xcstickers")
            })
        }) {
            write!(
                f,
                "{}:./{}",
                root.display(),
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            )
        } else {
            write!(f, "{}", path.display())
        }
    }
}
impl Location {
    fn at(path: &Path) -> Self {
        Self(std::path::absolute(path).unwrap_or_else(|_| path.into()))
    }
}
#[derive(Debug)]
pub struct Diagnostic {
    pub location: Option<PathBuf>,
    pub message: String,
}
impl From<String> for Diagnostic {
    fn from(message: String) -> Self {
        Self {
            location: None,
            message,
        }
    }
}
impl From<&str> for Diagnostic {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl From<anyhow::Error> for Diagnostic {
    fn from(error: anyhow::Error) -> Self {
        let location = error.downcast_ref::<Location>().map(|l| l.0.clone());
        let message = if location.is_some() {
            error
                .chain()
                .skip(1)
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join(": ")
        } else {
            format!("{error:#}")
        };
        Self { location, message }
    }
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(path) = &self.location {
            write!(f, "{}: ", Location(path.clone()))?;
        }
        f.write_str(&self.message)
    }
}
#[derive(Default)]
pub struct Report {
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub notices: Vec<Diagnostic>,
    files: Option<Vec<String>>,
    tags: Option<BTreeSet<Vec<String>>>,
    version: bool,
}

impl Report {
    pub fn write(&self, format: &str, mut stdout: impl std::io::Write) -> Result<()> {
        let mut root = json!({});
        let mut text = String::new();
        if self.version {
            root["com.apple.actool.version"] =
                json!({"bundle-version":"25509","short-bundle-version":"27.3"});
            text.push_str("/* com.apple.actool.version */\nbundle-version: 25509\nshort-bundle-version: 27.3\n");
        }
        if let Some(tags) = &self.tags {
            root["com.apple.actool.asset-tag-combinations"] = json!(tags);
            text.push_str("/* com.apple.actool.asset-tag-combinations */\n");
            for set in tags {
                text.push_str(&set.join(", "));
                text.push('\n');
            }
        }
        for (section, severity, messages) in [
            ("errors", "error", &self.errors),
            ("warnings", "warning", &self.warnings),
            ("notices", "note", &self.notices),
        ] {
            if messages.is_empty() {
                continue;
            }
            let key = format!("com.apple.actool.{section}");
            text.push_str(&format!("/* {key} */\n"));
            root[key] = Value::Array(
                messages
                    .iter()
                    .map(|message| {
                        if let Some(path) = &message.location {
                            text.push_str(
                                &format!("{}: ", Location(path.clone())).replace(['\r', '\n'], " "),
                            );
                        }
                        text.push_str(&format!(
                            "{severity}: {}\n",
                            message.message.lines().collect::<Vec<_>>().join(" ")
                        ));
                        json!({"description":message.to_string()})
                    })
                    .collect(),
            );
        }
        if let Some(files) = &self.files {
            root["com.apple.actool.compilation-results"] = json!({"output-files":files});
            text.push_str("/* com.apple.actool.compilation-results */\n");
            for file in files {
                text.push_str(file);
                text.push('\n');
            }
        }

        match format {
            "human-readable-text" => std::io::Write::write_all(&mut stdout, text.as_bytes())?,
            "binary1" => plist::to_writer_binary(stdout, &root)?,
            _ => plist::to_writer_xml(stdout, &root)?,
        }
        Ok(())
    }
}
fn xml(data: &Value) -> Result<Vec<u8>> {
    let mut buf = vec![];
    plist::to_writer_xml(&mut buf, data)?;
    Ok(buf)
}
type Outputs = BTreeMap<PathBuf, Vec<u8>>;
fn compile(
    args: &Args,
    assets: &[assets::Asset],
    dir: &Path,
    outputs: &mut Outputs,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Option<packs::Manifest>> {
    let blocked = assets
        .iter()
        .filter_map(|a| {
            if args.mac()
                && !matches!(
                    a.kind,
                    assets::Kind::Image
                        | assets::Kind::Color
                        | assets::Kind::Data
                        | assets::Kind::Symbol
                        | assets::Kind::Icon
                        | assets::Kind::Metal(_)
                        | assets::Kind::Atlas(_)
                )
            {
                return Some(a.path.display().to_string());
            }
            if a.kind.metadata_only() {
                return Some(a.path.display().to_string());
            }
            if matches!(a.kind, assets::Kind::Metal(_) | assets::Kind::Recognition) {
                for entry in &a.entries {
                    let file = entry.filename.as_deref()?;
                    let check =
                        assets::child(&a.path, file).and_then(|path| Ok(path.symlink_metadata()?));
                    if let Err(error) = check {
                        return Some(format!("{} / {file} ({error})", a.path.display()));
                    }
                }
            }
            None
        })
        .collect::<Vec<_>>();
    ensure!(
        blocked.is_empty(),
        "Unsupported or missing {} assets for Assets.car: {}",
        if args.mac() { "macOS" } else { "iOS" },
        blocked.join(", ")
    );
    let mut car = car::Catalog::default();
    let mut info = json!({});
    let mut pending: BTreeSet<_> = args
        .app_icon
        .iter()
        .chain(&args.alternate_app_icon)
        .collect();
    let mut seen = BTreeSet::new();
    let mut packs = packs::Packs::new(args)?;
    let odr = packs.enabled;
    if args.mac() {
        ensure!(
            !odr && args.launch_image.is_none() && !args.include_sticker_content,
            "iOS launch images, stickers and on-demand packs are unavailable for macOS catalogs"
        );
    }
    let native_atlas = |a: &assets::Asset| {
        args.mac()
            || args.shared_sheets()
            || args.optimization.as_deref() == Some("space")
            || odr && !a.tags.is_empty()
            || match &a.kind {
                assets::Kind::Atlas(sprites) => {
                    a.name.contains('/')
                        || sprites.iter().any(|s| {
                            s.entries.iter().any(|e| {
                                e.language_direction.is_some()
                                    || !e.appearances.is_empty()
                                    || e.display_gamut.is_some()
                            })
                        })
                }
                _ => false,
            }
    };
    if args.flattened_app_icon_path.is_some() {
        ensure!(
            args.app_icon.is_some(),
            "Specify --app-icon with --flattened-app-icon-path"
        );
    }
    {
        let mut names: BTreeSet<_> = assets.iter().map(|asset| &asset.name).collect();
        for asset in assets {
            if native_atlas(asset)
                && let assets::Kind::Atlas(sprites) = &asset.kind
            {
                for sprite in sprites {
                    ensure!(
                        names.insert(&sprite.name),
                        "Duplicate sprite name {}",
                        sprite.name
                    );
                }
            }
        }
    }
    let mut launch = args.launch_image.as_deref();
    for asset in assets {
        if let assets::Kind::Stickers(spec) = &asset.kind {
            if args.include_sticker_content
                || (args.stickers_icon_role.as_deref() != Some("host-app")
                    && (!args.bundle_identifier.is_empty()
                        || args.sticker_pack_identifier_prefix.is_some()
                        || !args.sticker_pack_strings_file.is_empty()
                        || asset
                            .path
                            .ancestors()
                            .any(|p| p.extension().is_some_and(|e| e == "xcstickers"))))
            {
                stickers::pack(args, asset, spec, dir, outputs, &mut info)
                    .with_context(|| Location::at(&asset.path))?;
            }
            continue;
        }
        if matches!(asset.kind, assets::Kind::StickerIcon) {
            if pending.remove(&asset.name) || args.app_icon.is_none() {
                stickers::icons(args, asset, dir, outputs, &mut info)
                    .with_context(|| Location::at(&asset.path))?;
            }
            continue;
        }
        if !asset.tags.is_empty() && packs.enabled {
            let catalog = packs
                .catalog(asset)
                .with_context(|| Location::at(&asset.path))?;
            if let assets::Kind::Atlas(sprites) = &asset.kind {
                atlas::compile(
                    &asset.name,
                    sprites,
                    dir,
                    outputs,
                    Some(catalog),
                    true,
                    false,
                )
            } else {
                asset.compile(args, catalog)
            }
            .with_context(|| Location::at(&asset.path))?;
            continue;
        }
        if let assets::Kind::Atlas(sprites) = &asset.kind {
            atlas::compile(
                &asset.name,
                sprites,
                dir,
                outputs,
                native_atlas(asset).then_some(&mut car),
                args.mac() || args.shared_sheets(),
                args.mac(),
            )
            .with_context(|| Location::at(&asset.path))?;
            continue;
        }
        if matches!(asset.kind, assets::Kind::Launch) {
            if args.launch_image.as_ref() == Some(&asset.name) {
                ensure!(
                    launch.take().is_some(),
                    "Duplicate launch image set {}",
                    asset.name
                );
                launch::compile(
                    asset,
                    dir,
                    outputs,
                    &mut info,
                    args.filter_for_device_os_version,
                )
                .with_context(|| Location::at(&asset.path))?;
            }
            continue;
        }
        if matches!(asset.kind, assets::Kind::Icon) {
            if !pending.remove(&asset.name)
                && !args.include_all_app_icons
                && !(args.mac() && asset.path.extension().is_some_and(|e| e == "iconset"))
            {
                continue;
            }
            ensure!(seen.insert(&asset.name), "Duplicate icon {}", asset.name);
            if args.mac() {
                icns::compile(asset, args, &mut car, dir, outputs, &mut info)
                    .with_context(|| Location::at(&asset.path))?;
                continue;
            }
            let icons = icons::Icons::compile(asset, args, &mut car, &mut info)
                .with_context(|| Location::at(&asset.path))?;
            if args.app_icon.as_ref() == Some(&asset.name) {
                if !args.skip_app_store_deployment
                    && args.platform != "iphonesimulator"
                    && !icons.has_store_icon
                {
                    warnings.push(Diagnostic {
                        location: Some(Location::at(&asset.path).0),
                        message: "Include a 1024x1024 App Store icon for distribution.".into(),
                    });
                }
                if let Some(path) = &args.flattened_app_icon_path {
                    let bytes = icons.flattened.context("No base icon to flatten")?;
                    ensure!(
                        outputs.insert(path.clone(), bytes).is_none(),
                        "Conflicting flattened icon output"
                    );
                }
            }
            for (name, data) in icons.files {
                ensure!(
                    outputs.insert(dir.join(&name), data).is_none(),
                    "Duplicate icon file {name}"
                );
            }
        } else {
            asset
                .compile(args, &mut car)
                .with_context(|| Location::at(&asset.path))?;
        }
    }
    let manifest = packs.finish(args, dir, outputs)?;
    ensure!(launch.is_none(), "Missing iOS launch image set: {launch:?}");
    ensure!(
        pending.is_empty(),
        "Missing {} app icon sets: {pending:?}",
        if args.mac() { "macOS" } else { "iOS" }
    );
    if let Some(path) = &args.output_partial_info_plist {
        if args.include_partial_info_plist_localizations.as_deref() != Some("NO") {
            let mut languages = BTreeSet::new();
            for entry in assets.iter().flat_map(|asset| &asset.entries) {
                if (entry.color.is_some() || entry.filename.as_ref().is_some_and(|f| !f.is_empty()))
                    && let Some(language) = &entry.locale
                {
                    languages.insert(language.as_str());
                }
            }
            if let Some(stickers) = info["CFBundleLocalizations"].as_array() {
                languages.extend(stickers.iter().filter_map(Value::as_str));
            }
            if !languages.is_empty() {
                info["CFBundleLocalizations"] = json!(languages);
            }
        }
        if let Some(name) = &args.accent_color {
            info["NSAccentColorName"] = json!(name);
        }
        if let Some(name) = &args.widget_background_color {
            info["NSWidgetBackgroundColorName"] = json!(name);
        }
        ensure!(
            outputs.insert(path.clone(), xml(&info)?).is_none(),
            "Conflicting partial plist output"
        );
    }
    if !args.mac() || !car.is_empty() {
        ensure!(
            outputs
                .insert(
                    dir.join("Assets.car"),
                    car.finish(args.deployment_target(), args.mac())?
                )
                .is_none(),
            "Conflicting Assets.car output"
        );
    }
    Ok(manifest)
}
fn check_output(path: &Path, compile: Option<&Path>) -> Result<()> {
    for parent in path
        .ancestors()
        .skip(1)
        .take_while(|p| !p.as_os_str().is_empty())
    {
        if let Ok(meta) = parent.symlink_metadata() {
            ensure!(
                meta.is_dir(),
                "Unsafe output directory {}",
                parent.display()
            );
        }
        if Some(parent) == compile {
            break;
        }
    }
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.is_file(), "Unsafe output {}", path.display());
    }

    Ok(())
}

fn write_file(args: &Args, path: &Path, data: &[u8]) -> Result<()> {
    if args.enable_incremental_distill.as_deref() == Some("YES") {
        use std::io::{ErrorKind, Read};
        match fs::File::open(path) {
            Ok(mut file) if file.metadata()?.len() == data.len() as u64 => {
                let mut buf = [0u8; 16384];
                let mut matches = true;
                for chunk in data.chunks(buf.len()) {
                    let bytes = &mut buf[..chunk.len()];
                    file.read_exact(bytes)?;
                    if bytes != chunk {
                        matches = false;
                        break;
                    }
                }
                if matches {
                    return Ok(());
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, data)?;
    Ok(())
}

fn dependencies(args: &Args, path: &Path, paths: &[String]) -> Result<()> {
    check_output(path, args.compile.as_deref())?;
    let destination = std::path::absolute(path)?;
    ensure!(
        !paths.iter().any(|output| Path::new(output) == destination),
        "Dependency file conflicts with a generated file"
    );
    let mut deps = b"\0actool-25509\0".to_vec();
    for p in args
        .inputs
        .iter()
        .chain(&args.asset_pack_output_specifications)
        .map(PathBuf::as_path)
        .chain(
            args.sticker_pack_strings_file
                .iter()
                .filter_map(|s| s.splitn(3, ':').nth(2).map(Path::new)),
        )
    {
        ensure!(
            std::path::absolute(p)? != destination,
            "Dependency file conflicts with an input"
        );
        deps.push(0x10);
        deps.extend(std::path::absolute(p)?.to_string_lossy().as_bytes());
        deps.push(0);
    }
    for p in paths {
        deps.push(0x40);
        deps.extend(p.as_bytes());
        deps.push(0);
    }

    write_file(args, path, &deps)
}
fn run(args: &mut Args, report: &mut Report) -> Result<()> {
    if args.version {
        report.version = true;
        return Ok(());
    }
    let symbols = args.generate_objc_asset_symbols.is_some()
        || args.generate_swift_asset_symbols.is_some()
        || args.generate_asset_symbol_index.is_some();
    if args.swift_compatibility && symbols {
        args.compile = None;
    }
    if !args.print_asset_tag_combinations && args.compile.is_none() && !symbols {
        return Ok(());
    }
    args.select_devices()?;
    if args.compile.is_some()
        && !args.print_asset_tag_combinations
        && matches!(
            args.lightweight_asset_runtime_mode.as_str(),
            "disabled" | "NO"
        )
    {
        report.notices.push("The Apple system asset runtime is unavailable in xactool. This build uses the bundled Rust implementation.".into());
    }
    if !args.print_asset_tag_combinations && args.compile.is_some() {
        ensure!(
            !args.inputs.is_empty(),
            "Specify at least one .xcassets directory"
        );
        if args.swift_compatibility
            && args.output_partial_info_plist.is_none()
            && args.app_icon.take().is_some()
        {
            report.notices.push(
                "Compiling app icons requires passing \"--output-partial-info-plist [path]\"."
                    .into(),
            );
        }
    }
    if args.enable_incremental_distill.as_deref() == Some("YES")
        && !args.print_asset_tag_combinations
        && let Some(dir) = &args.compile
    {
        args.cache = Some(cache::Cache::new(dir)?);
    }
    let result = process(args, report, symbols);
    if !args.print_asset_tag_combinations
        && (args.compile.is_some() || (!args.swift_compatibility && result.is_ok()))
        && let Some(path) = &args.export_dependency_info
        && let Err(error) = dependencies(args, path, report.files.as_deref().unwrap_or_default())
    {
        report.errors.push(
            format!(
                "Could not write dependency info {}: {error:#}",
                path.display()
            )
            .into(),
        );
    }
    result
}

fn load_catalogs(args: &Args, report: &mut Report) -> Result<Vec<assets::Asset>> {
    let mut assets = vec![];
    for dir in &args.inputs {
        if args.mac() && dir.extension().is_some_and(|e| e == "iconset") {
            assets.push(assets::iconset(dir).with_context(|| Location::at(dir))?);
            continue;
        }
        if dir.extension().is_some_and(|e| e == "icon") {
            assets.push(assets::composer(dir).with_context(|| dir.display().to_string())?);
            continue;
        }
        ensure!(
            dir.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xcassets")
                    || ext.eq_ignore_ascii_case("xcstickers")),
            "Expected an .xcassets directory, got {}",
            dir.display()
        );
        assets::load(dir, "", args, &mut assets, &mut report.warnings).map_err(|error| {
            if error.downcast_ref::<Location>().is_some() {
                error
            } else {
                error.context(Location::at(dir))
            }
        })?;
    }
    let mut images = BTreeSet::new();
    assets.retain(|asset| {
        if matches!(asset.kind,assets::Kind::Image) && !images.insert(asset.name.clone()){
            report.warnings.push(Diagnostic{location:Some(Location::at(&asset.path).0),message:format!("The image set name \"{}\" is used by multiple image sets. Keeping the first set.",asset.name)});
            return false;
        }
        true
    });
    for asset in &mut assets {
        packs::normalize(&mut asset.tags)?;
    }
    Ok(assets)
}
fn process(args: &Args, report: &mut Report, symbols: bool) -> Result<()> {
    let assets = load_catalogs(args, report)?;
    if args.print_asset_tag_combinations {
        let mut sets = BTreeSet::new();
        for asset in assets {
            if !asset.tags.is_empty() {
                sets.insert(asset.tags);
            }
        }
        report.tags = Some(sets);
        return Ok(());
    }
    let mut outputs = Outputs::new();
    let manifest = if let Some(dir) = &args.compile {
        compile(args, &assets, dir, &mut outputs, &mut report.warnings)?
    } else {
        None
    };
    if symbols {
        symbols::generate(args, &assets, &mut outputs)?;
        if args.compile.is_none() {
            let mut files = vec![];
            for (path, data) in outputs {
                match check_output(&path, None).and_then(|_| write_file(args, &path, &data)) {
                    Ok(()) => {
                        files.push(std::path::absolute(&path)?.to_string_lossy().into_owned())
                    }
                    Err(error) => report
                        .errors
                        .push(format!("Could not write {}: {error:#}", path.display()).into()),
                }
            }
            report.files = Some(files);
            return Ok(());
        }
    }
    let manifest_path = manifest.as_ref().map(packs::Manifest::path);
    if let Some(path) = &manifest_path {
        ensure!(!outputs.contains_key(path), "Conflicting manifest output");
    }
    for path in outputs.keys().chain(manifest_path.iter()) {
        check_output(path, args.compile.as_deref())?;
    }
    let mut paths = outputs
        .keys()
        .chain(manifest_path.iter())
        .collect::<Vec<_>>();
    if args.swift_compatibility {
        paths.sort_by_key(|path| {
            if Some(*path) == args.output_partial_info_plist.as_ref() {
                0
            } else if path.ends_with("Assets.car") {
                2
            } else {
                1
            }
        });
    }
    let paths = paths
        .into_iter()
        .map(|p| std::path::absolute(p).map(|p| p.to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    // Match the manifest's modtime hash to the actual pack files.
    let epoch = std::env::var_os("SOURCE_DATE_EPOCH")
        .filter(|_| manifest.is_some())
        .map(|value| -> Result<_> {
            let seconds = value
                .to_str()
                .context("Non-UTF8 SOURCE_DATE_EPOCH")?
                .parse::<u64>()
                .context("Invalid SOURCE_DATE_EPOCH")?;
            std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_secs(seconds))
                .context("SOURCE_DATE_EPOCH out of range")
        })
        .transpose()?;
    for (path, data) in outputs {
        write_file(args, &path, &data).with_context(|| path.display().to_string())?;
        if let Some(time) = epoch
            && path
                .parent()
                .and_then(Path::extension)
                .is_some_and(|ext| ext == "assetpack")
        {
            fs::File::options()
                .write(true)
                .open(&path)?
                .set_modified(time)?;
        }
    }
    if let Some(manifest) = manifest {
        write_file(args, &manifest.path(), &manifest.serialize()?)?;
    }
    report.files = Some(paths);
    Ok(())
}
/// Execute actool arguments without changing the process working directory.
/// Pass arguments without argv[0]. Relative paths use the caller's working directory.
pub fn execute(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
    rasterizer: Option<SvgRasterizer>,
) -> Result<(Report, String), clap::Error> {
    let args = Args::try_parse_from(std::iter::once("xactool".into()).chain(arguments))?;
    Ok(execute_args(args, rasterizer))
}

fn execute_args(mut args: Args, rasterizer: Option<SvgRasterizer>) -> (Report, String) {
    args.rasterizer = rasterizer;
    let mut report = Report::default();
    if let Err(error) = run(&mut args, &mut report) {
        report.errors.push(error.into());
    }
    (report, args.output_format)
}

pub struct CompileResult {
    /// Files relative to the bundle root, including Assets.car.
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    /// Partial Info.plist encoded as XML.
    pub info_plist: Vec<u8>,
    pub warnings: Vec<Diagnostic>,
}

pub struct XCAssetCompiler {
    pub deployment_target: String,
    pub target_devices: Vec<String>,
    pub rasterizer: Option<SvgRasterizer>,
}
impl XCAssetCompiler {
    pub fn new(target: impl Into<String>) -> Self {
        Self {
            deployment_target: target.into(),
            target_devices: vec![],
            rasterizer: None,
        }
    }
    pub fn compile(self, catalog: PathBuf) -> Result<CompileResult> {
        self.build(vec![catalog], None, true)
    }
    pub fn compile_catalogs(
        self,
        inputs: Vec<PathBuf>,
        app_icon: Option<String>,
    ) -> Result<CompileResult> {
        self.build(inputs, app_icon, false)
    }
    fn build(
        self,
        inputs: Vec<PathBuf>,
        app_icon: Option<String>,
        auto: bool,
    ) -> Result<CompileResult> {
        ensure!(
            !inputs.is_empty(),
            "Specify at least one .xcassets directory"
        );
        let mut args = Args::try_parse_from([
            "xactool",
            "--compile",
            ".",
            "--output-partial-info-plist",
            "Info.plist",
        ])?;
        args.inputs = inputs;
        args.minimum_deployment_target = Some(self.deployment_target);
        args.target_device = self.target_devices;
        if args.target_device.iter().any(|device| device == "mac") {
            args.platform = "macosx".into();
        }
        args.select_devices()?;
        args.app_icon = app_icon;
        args.rasterizer = self.rasterizer;
        let mut report = Report::default();
        let assets = load_catalogs(&args, &mut report)?;
        if auto {
            let mut icons = assets
                .iter()
                .filter(|a| matches!(a.kind, assets::Kind::Icon));
            args.app_icon = icons.next().map(|a| a.name.clone());
            ensure!(
                icons.next().is_none(),
                "Multiple icon sets. Select an icon with compile_catalogs"
            );
        }
        let mut files = Outputs::new();
        let dir = args.compile.as_deref().unwrap();
        compile(&args, &assets, dir, &mut files, &mut report.warnings)?;
        let info_plist = files
            .remove(Path::new("Info.plist"))
            .context("Missing partial plist")?;
        let files = files
            .into_iter()
            .map(|(p, v)| Ok((p.strip_prefix(dir)?.to_owned(), v)))
            .collect::<Result<_>>()?;
        Ok(CompileResult {
            files,
            info_plist,
            warnings: report.warnings,
        })
    }
}
