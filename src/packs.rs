//! Asset pack output specifications and embedded On-Demand Resources.
use crate::{
    Args, Outputs,
    assets::{Asset, Kind},
    car::Catalog,
    xml,
};
use anyhow::{Context, Result, ensure};
use md5::{Digest, Md5};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Spec {
    bundle_id: String,
    bundle_path: PathBuf,
    tags: Vec<String>,
}

pub struct Packs {
    pub enabled: bool,
    specs: BTreeMap<Vec<String>, Spec>,
    groups: BTreeMap<Vec<String>, Catalog>,
}

pub fn normalize(tags: &mut Vec<String>) -> Result<()> {
    ensure!(
        tags.iter().all(|tag| !tag.trim().is_empty()
            && !tag.contains(['/', ':', '\\', '*', '?', '"', '<', '>', '|'])
            && !tag.chars().any(char::is_control)),
        "Invalid on-demand tag"
    );
    tags.sort();
    tags.dedup();
    Ok(())
}

impl Packs {
    pub fn new(args: &Args) -> Result<Self> {
        let mut specs = BTreeMap::new();
        if let Some(path) = &args.asset_pack_output_specifications {
            let entries: Vec<Spec> = plist::from_file(path)?;
            let mut ids = BTreeSet::new();
            for mut spec in entries {
                normalize(&mut spec.tags)?;
                ensure!(
                    !spec.tags.is_empty()
                        && !spec.bundle_id.is_empty()
                        && ids.insert(spec.bundle_id.clone()),
                    "Invalid or duplicate pack identifier"
                );
                ensure!(
                    spec.bundle_path
                        .extension()
                        .is_some_and(|ext| ext == "assetpack")
                        && spec
                            .bundle_path
                            .components()
                            .all(|p| p != std::path::Component::ParentDir),
                    "Invalid asset pack output path"
                );
                ensure!(
                    specs.insert(spec.tags.clone(), spec).is_none(),
                    "Duplicate tag combination"
                );
            }
        }
        let enabled = args
            .enable_on_demand_resources
            .as_deref()
            .map_or(args.asset_pack_output_specifications.is_some(), |s| {
                s == "YES"
            });
        Ok(Self {
            enabled,
            specs,
            groups: BTreeMap::new(),
        })
    }
    pub fn catalog(&mut self, asset: &Asset) -> Result<&mut Catalog> {
        ensure!(
            matches!(
                asset.kind,
                Kind::Image
                    | Kind::Color
                    | Kind::Symbol
                    | Kind::Data
                    | Kind::Metal(_)
                    | Kind::StandaloneMip(_)
                    | Kind::Recognition
                    | Kind::Atlas(_)
            ),
            "Only CAR assets can be placed in on-demand packs"
        );
        Ok(self.groups.entry(asset.tags.clone()).or_default())
    }
    pub fn finish(
        mut self,
        args: &Args,
        dir: &Path,
        outputs: &mut Outputs,
    ) -> Result<Option<Manifest>> {
        if self.groups.is_empty() {
            return Ok(None);
        }
        let mut tags: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut paths = BTreeMap::new();
        let mut resources = Vec::new();
        let explicit = args.asset_pack_output_specifications.is_some();
        let bundle = &args.bundle_identifier;
        if !explicit {
            ensure!(
                !bundle.is_empty()
                    && bundle
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
                "Specify a bundle identifier for embedded asset packs"
            );
        }
        let tag_list = |key: &str| -> Result<Vec<String>> {
            let value = setting(key)?;
            shlex::split(&value).with_context(|| format!("Invalid tag list in {key}"))
        };
        let initial = tag_list("ON_DEMAND_RESOURCES_INITIAL_INSTALL_TAGS")?;
        let prefetch = tag_list("ON_DEMAND_RESOURCES_PREFETCH_ORDER")?;
        let prefix = if explicit {
            String::new()
        } else {
            setting("ASSET_PACK_MANIFEST_URL_PREFIX")?
        };
        ensure!(
            prefix.is_empty()
                || (prefix.starts_with("https://") || prefix.starts_with("http://"))
                    && !prefix.chars().any(|c| c.is_control() || c.is_whitespace())
                    && prefix
                        .split_once("://")
                        .is_some_and(|(_, tail)| !tail.is_empty() && !tail.starts_with('/')),
            "Invalid HTTP(S) asset pack URL prefix"
        );
        let mut priorities = BTreeMap::new();
        // Swift Build TaskProducer gives a single prefetched tag priority 0.5.
        for (i, tag) in prefetch.iter().enumerate() {
            let last = prefetch.len() - 1;
            let priority = if last == 0 {
                0.5
            } else {
                (last - i) as f64 / last as f64 * 0.9 + 0.05
            };
            priorities.entry(tag).or_insert(priority);
        }
        for tag in &initial {
            priorities.insert(tag, 1.0);
        }
        for (combination, catalog) in self.groups {
            let priority = combination
                .iter()
                .filter_map(|t| priorities.get(t).copied())
                .reduce(f64::max);
            let (id, pack) = if explicit {
                let spec = self.specs.remove(&combination).with_context(|| {
                    format!("Missing asset pack output specification for {combination:?}")
                })?;
                (spec.bundle_id, spec.bundle_path)
            } else {
                // Swift Build uses MD5 only to name a sorted set of tags.
                let hash = format!("{:x}", Md5::digest(combination.join(":").as_bytes()));
                let mut prefix = format!("{bundle}.{}", combination.join("+"));
                let suffix = format!("-{hash}.assetpack");
                while prefix.len() + suffix.len() > 240 {
                    prefix.pop();
                }
                (
                    format!("{bundle}.asset-pack-{hash}"),
                    dir.join("OnDemandResources").join(prefix + &suffix),
                )
            };
            let car = catalog.finish(args.deployment_target(), args.mac())?;
            let mut metadata = json!({"CFBundleIdentifier":id,"Tags":combination});
            if let Some(value) = priority {
                metadata["Priority"] = json!(value);
            }
            let info = xml(&metadata)?;
            if !explicit {
                for tag in combination {
                    tags.entry(tag).or_default().insert(id.clone());
                }
                paths.insert(id.clone(), ["Assets.car"]);
                let filename = pack
                    .file_name()
                    .context("Missing asset pack name")?
                    .to_str()
                    .context("Non-UTF8 asset pack name")?;
                let url = if prefix.is_empty() {
                    format!("OnDemandResources/{filename}")
                } else {
                    use std::fmt::Write;
                    let mut url = prefix.clone();
                    for byte in filename.bytes() {
                        if byte.is_ascii_alphanumeric() || b"+,-._~".contains(&byte) {
                            url.push(char::from(byte));
                        } else {
                            write!(url, "%{byte:02X}")?;
                        }
                    }
                    url
                };
                resources.push(Resource {
                    id,
                    url,
                    pack: pack.clone(),
                    size: car.len() + info.len(),
                    priority,
                });
            }
            ensure!(
                outputs.insert(pack.join("Assets.car"), car).is_none(),
                "Duplicate asset pack path"
            );
            outputs.insert(pack.join("Info.plist"), info);
        }
        if !explicit {
            let requests = tags
                .into_iter()
                .map(|(tag, ids)| (tag, json!({"NSAssetPacks":ids})))
                .collect::<BTreeMap<_, _>>();
            outputs.insert(dir.join("OnDemandResources.plist"),xml(&json!({"NSBundleResourceRequestTags":requests,"NSBundleResourceRequestAssetPacks":paths}))?);
            return Ok(Some(Manifest {
                dir: dir.into(),
                resources,
            }));
        }
        Ok(None)
    }
}

struct Resource {
    id: String,
    url: String,
    pack: PathBuf,
    size: usize,
    priority: Option<f64>,
}

fn setting(name: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(v) => Ok(v),
        Err(std::env::VarError::NotPresent) => Ok(String::new()),
        Err(err) => Err(err).context(name.to_owned()),
    }
}

pub struct Manifest {
    dir: PathBuf,
    resources: Vec<Resource>,
}
impl Manifest {
    pub fn path(&self) -> PathBuf {
        self.dir.join("AssetPackManifest.plist")
    }
    pub fn serialize(self) -> Result<Vec<u8>> {
        let mut entries = vec![];
        for Resource {
            id,
            url,
            pack,
            size,
            priority,
        } in self.resources
        {
            let modified = |file: &str| pack.join(file).metadata()?.modified();
            let latest = modified("Assets.car")?.max(modified("Info.plist")?);
            let hash = plist::Date::from(latest).to_xml_format();
            let mut entry = json!({"bundleKey":id,"URL":url,"isStreamable":url.starts_with("https:") || url.starts_with("http:"),"uncompressedSize":size,"primaryContentHash":{"strategy":"modtime","hash":hash}});
            if let Some(value) = priority {
                entry["downloadPriority"] = json!(value);
            }
            entries.push(entry);
        }
        xml(&json!({"resources":entries}))
    }
}
