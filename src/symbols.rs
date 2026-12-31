use crate::{
    Args, Outputs,
    assets::{Asset, Kind},
    names::*,
    xml,
};
use anyhow::{Context, Result};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

fn escaped(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}
enum Style {
    Objc,
    Swift,
    Namespace,
}
fn symbol(s: &str, style: Style) -> String {
    let mut words = vec![];
    let mut current = String::new();
    let mut chars = s.chars().peekable();
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        if (!c.is_alphanumeric()
            || prev.is_lowercase() && c.is_uppercase()
            || prev.is_uppercase()
                && c.is_uppercase()
                && chars.peek().is_some_and(|x| x.is_lowercase())
            || prev.is_numeric() != c.is_numeric())
            && !current.is_empty()
        {
            words.push(std::mem::take(&mut current));
        }
        if c.is_alphanumeric() {
            current.push(c);
        }
        prev = c;
    }
    if !current.is_empty() {
        words.push(current);
    }
    let objc = matches!(style, Style::Objc);
    while !objc
        && words.len() > 1
        && matches!(
            words.last().unwrap().to_lowercase().as_str(),
            "image" | "color"
        )
    {
        words.pop();
    }
    let uncased = |s: &String| !s.chars().any(char::is_lowercase);
    let mut result = String::new();
    if words.iter().all(uncased) {
        if objc && words.len() > 1 {
            result.push('_');
        }
        result.push_str(&words.join("_"));
    } else {
        for (i, w) in words.iter().enumerate() {
            let mut cs = w.chars();
            let first = cs.next().unwrap();
            if i == 0 && matches!(style, Style::Swift) {
                if uncased(w) {
                    result.push_str(&w.to_lowercase());
                    continue;
                }
                result.extend(first.to_lowercase());
            } else {
                result.extend(first.to_uppercase());
            }
            result.push_str(cs.as_str());
        }
    }
    if objc {
        result.retain(|c| c.is_ascii());
    } else if result.starts_with(char::is_numeric) {
        result.insert(0, '_');
    } else if KEYWORDS.contains(&result.as_str()) {
        return format!("`{result}`");
    }
    result
}
#[derive(Default)]
struct Node {
    children: BTreeMap<String, Node>,
    name: String,
    symbol: String,
    warning: Option<String>,
}
impl Node {
    fn insert(&mut self, path: &str) {
        let mut current = self;
        let mut full = String::new();
        for part in path.split('/') {
            if !full.is_empty() {
                full.push('/');
            }
            full.push_str(part);
            current = current.children.entry(part.into()).or_default();
            current.name = escaped(&full);
        }
    }
    fn resolve(&mut self, kind: &str) {
        let mut used = HashSet::new();
        for (key, node) in &mut self.children {
            let folder = !node.children.is_empty();
            let sym = symbol(
                key,
                if folder {
                    Style::Namespace
                } else {
                    Style::Swift
                },
            );
            let what = if folder {
                "namespace".to_owned()
            } else {
                format!("{kind} asset name")
            };
            let noun = if folder { "namespace" } else { "asset" };
            let issue = if sym.is_empty() {
                Some("an empty symbol".to_owned())
            } else if !used.insert((folder, sym.clone())) {
                Some(format!(
                    "the symbol \"{}\" which already exists",
                    sym.trim_matches('`')
                ))
            } else {
                None
            };
            node.warning = issue.map(|s| {
                format!(
                    "The \"{}\" {what} resolves to {s}. Try renaming the {noun}.",
                    node.name
                )
            });
            node.symbol = sym;
            node.resolve(kind);
        }
    }
}
struct Members<'a> {
    kind: &'a str,
    ty: &'a str,
    conflicts: &'a [&'a str],
    resource: bool,
    shape: bool,
    warnings: bool,
}
impl Members<'_> {
    fn write(&self, root: &Node, path: &str, depth: usize, out: &mut String) {
        let pad = "    ".repeat(depth);
        let kind = self.kind;
        let ty = self.ty;
        for node in root.children.values() {
            let name = &node.name;
            let sym = &node.symbol;
            let folder = !node.children.is_empty();
            if self.shape && folder {
                continue;
            }
            let warn = |out: &mut String, text: &str| {
                if self.warnings && !self.shape {
                    out.push_str(&format!("{pad}#warning(\"{}\")\n\n", escaped(text)));
                }
            };
            if let Some(message) = &node.warning {
                if self.resource || folder {
                    warn(out, message);
                }
                continue;
            }
            let bare = sym.trim_matches('`');
            if depth == 1 && self.conflicts.contains(&bare) {
                let class = ty.rsplit('.').next().unwrap();
                warn(
                    out,
                    &format!(
                        "The \"{name}\" {kind} asset name resolves to a conflicting {class} symbol \"{bare}\". Try renaming the asset."
                    ),
                );
                continue;
            }
            let doc = format!("{pad}/// The \"{name}\" asset catalog");
            if folder {
                out.push_str(&format!(
                    "{doc} resource namespace.\n{pad}enum {sym} {{\n\n"
                ));
                self.write(node, &format!("{path}.{sym}"), depth + 1, out);
                out.push_str(&format!("{pad}}}\n\n"));
            } else if self.resource {
                out.push_str(&format!("{doc} {kind} resource.\n{pad}static let {sym} = {ty}(name: \"{name}\", bundle: resourceBundle)\n\n"));
            } else {
                out.push_str(&format!("{doc} {kind}.\n{pad}static var {sym}: {ty} {{"));
                if ty == "SwiftUI.Color" {
                    out.push_str(&format!(" .init({path}.{sym}) }}\n\n"));
                } else {
                    let condition = if ty.starts_with("UIKit") {
                        "!os(watchOS)"
                    } else {
                        "!targetEnvironment(macCatalyst)"
                    };
                    out.push_str(&format!("\n#if {condition}\n{pad}    .init(resource: {path}.{sym})\n#else\n{pad}    .init()\n#endif\n{pad}}}\n\n"));
                }
            }
        }
    }
}

fn swift(args: &Args, trees: &[Node; 2], warnings: bool) -> Result<String> {
    let old = args
        .minimum_deployment_target
        .as_deref()
        .and_then(|target| target.split('.').next())
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major < if args.mac() { 14 } else { 17 });
    let backwards = match args
        .generate_asset_symbol_backwards_deployment_support
        .as_deref()
    {
        Some("YES") => true,
        Some("NO") if old => return Ok(String::new()),
        _ => old,
    };
    let extensions = args.generate_swift_asset_symbol_extensions.as_deref() != Some("NO");
    let mut template = include_str!("symbols.swift.in").replace("\r\n", "\n");
    if !extensions {
        template.truncate(template.find("// MARK: - Color Symbol Extensions").unwrap());
    }
    if backwards {
        template.push_str(&include_str!("backwards.swift.in").replace("\r\n", "\n"));
    } else {
        for from in [
            "iOS 11.0, macOS 10.13, tvOS 11.0, *",
            "iOS 11.0, macOS 10.7, tvOS 11.0, *",
            "iOS 13.0, macOS 10.15, tvOS 13.0, watchOS 6.0, *",
        ] {
            template = template.replace(from, "iOS 17.0, macOS 14.0, tvOS 17.0, watchOS 10.0, *");
        }
        template = template
            .replace("macOS 10.13, *", "macOS 14.0, *")
            .replace("macOS 10.7, *", "macOS 14.0, *")
            .replace("iOS 11.0, tvOS 11.0, *", "iOS 17.0, tvOS 17.0, *")
            .replace("ColorResource", "DeveloperToolsSupport.ColorResource")
            .replace("ImageResource", "DeveloperToolsSupport.ImageResource");
    }
    let prefix = if backwards {
        ""
    } else {
        "DeveloperToolsSupport."
    };
    let color = format!("{prefix}ColorResource");
    let image = format!("{prefix}ImageResource");
    let slots: [(usize, &str, &[&str]); 8] = [
        (0, &color, &[]),
        (1, &image, &[]),
        (0, "AppKit.NSColor", NS_COLOR_CONFLICTS),
        (0, "UIKit.UIColor", UI_COLOR_CONFLICTS),
        (0, "SwiftUI.Color", COLOR_CONFLICTS),
        (0, "SwiftUI.Color", COLOR_CONFLICTS),
        (1, "AppKit.NSImage", NS_IMAGE_CONFLICTS),
        (1, "UIKit.UIImage", UI_IMAGE_CONFLICTS),
    ];
    let mut out = String::new();
    let mut i = 0;
    let mut skip = 0;
    let mut appkit = 0;
    let mut skipped_block = false;
    for line in template.split_inclusive('\n') {
        let members = line.starts_with("@members@");
        if skip > 0 {
            if line.starts_with("#if ") {
                skip += 1;
            }
            if line.starts_with("#endif") {
                skip -= 1;
                skipped_block = skip == 0;
            }
            if members {
                i += 1;
            }
            continue;
        }
        if std::mem::take(&mut skipped_block) && line == "\n" {
            continue;
        }
        if let Some(fw) = line
            .strip_prefix("#if canImport(")
            .and_then(|s| s.strip_suffix(")\n"))
            .filter(|s| matches!(*s, "AppKit" | "UIKit" | "SwiftUI"))
        {
            let mut omit = !extensions && !backwards
                || !args.generate_asset_symbol_framework_support.is_empty()
                    && !args
                        .generate_asset_symbol_framework_support
                        .iter()
                        .any(|f| f == fw);
            if fw == "AppKit" && i == 8 && appkit < 2 {
                omit |= trees[appkit].children.is_empty();
                appkit += 1;
            }
            if omit {
                skip = 1;
                continue;
            }
        }
        if let Some(end) = line.strip_prefix("@members@") {
            let (j, ty, conflicts) = slots[i];
            Members {
                kind: if j == 0 { "color" } else { "image" },
                ty,
                conflicts,
                resource: i < 2,
                shape: i == 5,
                warnings,
            }
            .write(&trees[j], "", 1, &mut out);
            out.push_str(end);
            i += 1;
        } else {
            out.push_str(line);
        }
    }
    Ok(out)
}

pub fn generate(args: &Args, assets: &[Asset], outputs: &mut Outputs) -> Result<()> {
    let warnings = args.generate_asset_symbol_warnings.as_deref() != Some("NO");
    let mut trees = [Node::default(), Node::default()];
    let mut header = String::from(
        "#import <Foundation/Foundation.h>\n\n#if __has_attribute(swift_private)\n#define AC_SWIFT_PRIVATE __attribute__((swift_private))\n#else\n#define AC_SWIFT_PRIVATE\n#endif\n\n",
    );
    let mut index = json!({"symbols":[]});
    let mut symbol_rows = vec![];
    for (j, (kind, prefix)) in [("color", "ACColorName"), ("image", "ACImageName")]
        .into_iter()
        .enumerate()
    {
        let mut seen = HashSet::new();
        let mut group: Vec<_> = assets
            .iter()
            .filter(|a| {
                matches!(
                    (&a.kind, j),
                    (Kind::Color, 0) | (Kind::Image | Kind::Symbol, 1)
                ) && seen.insert(&a.name)
            })
            .collect();
        if j == 0 && !group.is_empty() {
            header.push_str(&format!("/// The resource bundle ID.\nstatic NSString * const ACBundleID AC_SWIFT_PRIVATE = @\"{}\";\n\n",escaped(&args.bundle_identifier)));
        }
        group.sort_by_cached_key(|a| {
            let leaf = a.name.rsplit('/').next().unwrap();
            (
                leaf.nfd()
                    .filter(|&c| !is_combining_mark(c))
                    .collect::<String>(),
                leaf.to_owned(),
                a.name.clone(),
            )
        });
        let mut symbols = HashSet::new();
        let mut rows = vec![];
        for asset in group {
            let name = escaped(&asset.name);
            trees[j].insert(&asset.name);
            if args.generate_asset_symbol_index.is_some() {
                let leaf = asset.name.rsplit('/').next().unwrap();
                let swift = symbol(leaf, Style::Swift);
                if !swift.is_empty() {
                    let root = args
                        .inputs
                        .iter()
                        .find(|p| asset.path.starts_with(p))
                        .context("Missing catalog root")?;
                    let relative = asset
                        .path
                        .strip_prefix(root)?
                        .to_string_lossy()
                        .replace('\\', "/");
                    let mut row = json!({"swiftSymbol":swift,"catalogPath":std::path::absolute(root)?,"relativePath":format!("./{relative}")});
                    let objc = symbol(leaf, Style::Objc);
                    if !objc.is_empty() {
                        row["objcSymbol"] = json!(format!("{prefix}{objc}"));
                    }
                    if args.mac() && matches!(asset.kind, Kind::Symbol) {
                        symbol_rows.push(row);
                    } else {
                        rows.push(row);
                    }
                }
            }
            let id = format!("{prefix}{}", symbol(&asset.name, Style::Objc));
            let issue = if id == prefix {
                "an empty symbol".into()
            } else if !symbols.insert(id.clone()) {
                format!("the symbol \"{id}\" which already exists")
            } else {
                header.push_str(&format!("/// The \"{name}\" asset catalog {kind} resource.\nstatic NSString * const {id} AC_SWIFT_PRIVATE = @\"{name}\";\n\n"));
                continue;
            };
            if warnings {
                header.push_str(&format!("#warning The \"{name}\" {kind} asset name resolves to {issue}. Try renaming the asset.\n\n"));
            }
        }
        trees[j].resolve(kind);
        index[format!("{kind}s")] = json!(rows);
    }
    index["symbols"] = json!(symbol_rows);
    header.push_str("#undef AC_SWIFT_PRIVATE\n");
    if let Some(path) = &args.generate_objc_asset_symbols {
        outputs.insert(path.clone(), header.into_bytes());
    }
    if let Some(path) = &args.generate_swift_asset_symbols {
        outputs.insert(path.clone(), swift(args, &trees, warnings)?.into_bytes());
    }
    if let Some(path) = &args.generate_asset_symbol_index {
        outputs.insert(path.clone(), xml(&index)?);
    }
    Ok(())
}
