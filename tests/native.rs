mod common;
use common::{le, renditions};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn set(root: &Path, path: &str, data: Value) -> PathBuf {
    let dir = root.join(path);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Contents.json"), data.to_string()).unwrap();
    dir
}
fn tool(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .env("PATH", "")
        .env("SOURCE_DATE_EPOCH", "1704067200")
        .env_remove("ON_DEMAND_RESOURCES_PREFETCH_ORDER")
        .env_remove("ON_DEMAND_RESOURCES_INITIAL_INSTALL_TAGS")
        .env_remove("ASSET_PACK_MANIFEST_URL_PREFIX")
        .args(args)
        .output()
        .unwrap()
}
fn run(root: &Path, args: &[&str]) {
    let result = tool(root, args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
fn regular_symbol_cache_has_ios_point_sizes_scales_and_alpha() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let set = set(
        root,
        "A.xcassets/Mark.symbolset",
        json!({"symbols":[{"filename":"mark.svg"}]}),
    );
    let mut svg =
        String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300">"#);
    for size in ["S", "M", "L"] {
        svg.push_str(&format!(r#"<line id="Baseline-{size}" x1="0" x2="300" y1="100" y2="100"/><line id="Capline-{size}" x1="0" x2="300" y1="29.54" y2="29.54"/>"#));
    }
    svg.push_str(r#"<g id="Symbols"><g id="Regular-M"><path d="M0 0H100V100Z"/></g></g></svg>"#);
    fs::write(set.join("mark.svg"), svg).unwrap();
    for model in [None, Some("iPad14,3")] {
        let mut args = vec!["--compile", "out", "A.xcassets"];
        if let Some(id) = model {
            args.extend(["--filter-for-device-model", id]);
        }
        run(root, &args);
        let car = fs::read(root.join("out/Assets.car")).unwrap();
        let rows = renditions(&car);
        assert_eq!(rows.len(), if model.is_some() { 4 } else { 10 });
        let mut seen = std::collections::BTreeSet::new();
        for (k, v) in rows {
            assert_eq!(&k[10..14], &[4, 0, 2, 0]);
            assert_eq!(k[16], 5);
            if le(v, 36) == 1017 {
                assert_eq!(le(v, 216), 64);
                assert_eq!(
                    (0..7).map(|i| le(v, 256 + 4 * i)).collect::<Vec<_>>(),
                    [3, 0, 15, 1, 17, 2, 20]
                );
                assert_eq!(le(v, 284), 1019);
                continue;
            }
            assert_eq!(k[k.len() - 2], 181);
            assert!(seen.insert((k[4], k[14])));
            if model.is_some() {
                assert_eq!(k[4], 2);
            }
            let side = [15, 17, 20][k[14] as usize] * k[4] as usize;
            assert_eq!((le(v, 12), le(v, 16)), (side, side));
            assert_eq!(&v[24..28], b" 8AG");
            let pixels = common::pixels(v);
            let stride = (side * 2).next_multiple_of(32);
            assert_eq!(pixels.len(), side * stride);
            assert_eq!(pixels[2 * side - 1], 255);
            assert_eq!(pixels[(side - 1) * stride + 1], 0);
        }
        assert_eq!(seen.len(), if model.is_some() { 3 } else { 9 });
    }
}
#[test]
fn shared_symbol_sheets_keep_the_regular_bitmap_pixels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["Alpha", "Beta"] {
        let dir = set(
            root,
            &format!("A.xcassets/{name}.symbolset"),
            json!({"symbols":[{"filename":"mark.svg"}]}),
        );
        let mut svg =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300">"#);
        for size in ["S", "M", "L"] {
            svg.push_str(&format!(r#"<line id="Baseline-{size}" x1="0" x2="300" y1="100" y2="100"/><line id="Capline-{size}" x1="0" x2="300" y1="29.54" y2="29.54"/>"#));
        }
        let path = if name == "Alpha" {
            "M0 0H100V100Z"
        } else {
            "M0 0V100H100Z"
        };
        svg.push_str(&format!(
            r#"<g id="Symbols"><g id="Regular-M"><path d="{path}"/></g></g></svg>"#
        ));
        fs::write(dir.join("mark.svg"), svg).unwrap();
    }
    run(root, &["--compile", "direct", "A.xcassets"]);
    run(
        root,
        &[
            "--compile",
            "packed",
            "--optimization",
            "space",
            "A.xcassets",
        ],
    );
    let a = fs::read(root.join("direct/Assets.car")).unwrap();
    let b = fs::read(root.join("packed/Assets.car")).unwrap();
    let direct = renditions(&a);
    let packed = renditions(&b);
    assert_eq!(packed.len(), 23);
    for (key, v) in direct {
        let link = packed.iter().find(|(k, _)| *k == key).unwrap().1;
        if le(v, 36) == 1017 {
            assert_eq!(v, link);
            continue;
        }
        assert_eq!(le(link, 36), 1003);
        let i = 184 + 28 + 36 + 8;
        assert_eq!(&link[i..i + 4], b"KLNI");
        let (x, y, w, h) = (
            le(link, i + 8),
            le(link, i + 12),
            le(link, i + 16),
            le(link, i + 20),
        );
        assert_eq!(&link[i + 24..i + 26], &[0, 0]);
        let (k, sheet) = packed
            .iter()
            .find(|(k, d)| le(d, 36) == 1004 && k[4] == key[4])
            .unwrap();
        assert_eq!(&k[k.len() - 6..], &[0, 0, 9, 0, 181, 0]);
        assert_eq!(k[16], 5);
        assert_eq!(le(sheet, 184 + le(sheet, 168) + 8), 11);
        let pixels = common::pixels(sheet);
        let original = common::pixels(v);
        let stride = le(sheet, 184 + le(sheet, 168) - 4);
        for j in 0..h {
            let start = (le(sheet, 16) - (y + h) + j) * stride + 2 * x;
            let source = j * (w * 2).next_multiple_of(32);
            assert_eq!(
                &pixels[start..start + 2 * w],
                &original[source..source + 2 * w]
            );
        }
    }
}

#[test]
fn small_gray_sheet_round_trips_raw_lzvn() {
    let temp = tempfile::tempdir().unwrap();
    let dir = set(
        temp.path(),
        "A.xcassets/Tiny.symbolset",
        json!({"symbols":[{"filename":"tiny.svg"}]}),
    );
    let mut svg =
        String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300">"#);
    for size in ["S", "M", "L"] {
        svg.push_str(&format!(r#"<line id="Baseline-{size}" x1="0" x2="300" y1="100" y2="100"/><line id="Capline-{size}" x1="0" x2="300" y1="29.54" y2="29.54"/>"#));
    }
    svg.push_str(r#"<g id="Symbols"><g id="Regular-M"><path d="M0 0H30V30H0Z"/></g></g></svg>"#);
    fs::write(dir.join("tiny.svg"), svg).unwrap();
    run(
        temp.path(),
        &[
            "--compile",
            "out",
            "--platform",
            "iphonesimulator",
            "--optimization",
            "space",
            "A.xcassets",
        ],
    );
    let car = fs::read(temp.path().join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    let sheet = rows
        .iter()
        .find(|(k, v)| k[4] == 1 && le(v, 36) == 1004)
        .unwrap()
        .1;
    let payload = &sheet[184 + le(sheet, 168)..];
    assert_eq!(le(payload, 8), 11);
    assert!(matches!(payload[36], 2 | 3));
    assert_ne!(&payload[48..52], b"bvxn");
    assert!(common::pixels(sheet).chunks_exact(2).any(|p| p[1] == 255));
}

#[test]
fn symbol_weights_direction_metrics_and_rendering_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Mark.symbolset",
        json!({"properties":{"symbol-rendering-intent":"hierarchical"},"symbols":[{"filename":"mark.svg","language-direction":"right-to-left"}]}),
    );
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><text id="template-version">Template v.6.0</text>"#,
    );
    for size in ["S", "M", "L"] {
        svg.push_str(&format!(r#"<line id="Baseline-{size}" x1="0" x2="300" y1="100" y2="100"/><line id="Capline-{size}" x1="0" x2="300" y1="30" y2="30"/>"#));
    }
    svg.push_str(r#"<g id="Symbols">"#);
    for (weight, width) in [("Ultralight", 20), ("Regular", 40), ("Black", 60)] {
        svg.push_str(&format!(r#"<line id="left-margin-{weight}-S" x1="1" x2="1" y1="0" y2="100"/><line id="right-margin-{weight}-S" x1="90" x2="90" y1="0" y2="100"/><g id="{weight}-S"><path class="hierarchical-0" d="M10 30H{width}V90H10Z"/></g>"#));
    }
    svg.push_str("</g></svg>");
    fs::write(dir.join("mark.svg"), &svg).unwrap();
    run(root, &["--compile", "out", "A.xcassets"]);
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 12);
    let vectors = rows
        .iter()
        .filter(|(_, v)| le(v, 36) == 1017)
        .collect::<Vec<_>>();
    assert_eq!(vectors.len(), 3);
    for (k, v) in rows.iter().filter(|(_, v)| le(v, 36) != 1017) {
        assert_eq!(&k[10..14], &[4, 0, 2, 0]);
        assert_eq!(&k[16..20], &[5, 0, 4, 0]);
        assert_eq!(k[k.len() - 2], 181);
        assert!(common::pixels(v).contains(&255));
        if k[4] == 1 && k[14] == 1 {
            assert_eq!((le(v, 12), le(v, 16)), (6, 14));
        }
    }
    for ((k, v), weight) in vectors.into_iter().zip([1, 4, 9]) {
        assert_eq!(&k[10..20], &[weight, 0, 1, 0, 0, 0, 5, 0, 4, 0]);
        assert_eq!(k[k.len() - 2], 59);
        assert_eq!(le(v, 8), 68);
        assert_eq!(le(v, 36), 1017);
        assert_eq!(le(v, 212), 1018);
        assert_eq!(le(v, 220), 7);
        assert_eq!(le(v, 224), 17);
        assert_eq!(le(v, 236), 6f32.to_bits() as usize);
        let extra = if weight == 4 { 24 } else { 0 };
        assert_eq!(le(v, 256), extra / 8);
        assert_eq!(le(v, 260 + extra), 1019);
        assert_eq!(le(v, 272 + extra), 3);
        assert_eq!(le(v, 276 + extra), 2);
        let mut data = vec![];
        lzfse_rust::decode_bytes(&v[292 + extra..], &mut data).unwrap();
        let svg = String::from_utf8(data).unwrap();
        let doc = resvg::usvg::roxmltree::Document::parse(&svg).unwrap();
        assert_eq!(
            doc.descendants().filter(|n| n.has_tag_name("path")).count(),
            1
        );
    }
    let extra = svg.replace(
        "</g></svg>",
        r#"<g id="Bold-M"><path d="M10 30H45V90H10Z"/></g></g></svg>"#,
    );
    fs::write(dir.join("mark.svg"), extra).unwrap();
    run(root, &["--compile", "extended", "A.xcassets"]);
    let bytes = fs::read(root.join("extended/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    let bold = rows
        .iter()
        .find(|(k, _)| k[10] == 7 && k[12] == 2)
        .unwrap()
        .1;
    let margin = |pos| f32::from_bits(le(bold, pos) as u32);
    assert!((margin(240) - 9. * 1.276 * 17. / 99.).abs() < 1e-5);
    assert!((margin(244) - 1.276 * 17. * 35. / 512.).abs() < 1e-5);
    fs::write(dir.join("mark.svg"), svg.replace("Baseline-M", "Missing")).unwrap();
    assert!(
        !tool(root, &["--compile", "bad", "A.xcassets"])
            .status
            .success()
    );
    assert!(!root.join("bad/Assets.car").exists());
}

#[test]
fn resource_tags_split_catalogs_and_follow_explicit_specifications() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, tags) in [
        ("Base", vec![]),
        ("First", vec!["b", "a"]),
        ("Second", vec!["a", "b"]),
        ("Third", vec!["a"]),
    ] {
        let dir = set(
            root,
            &format!("A.xcassets/{name}.dataset"),
            json!({"data":[{"filename":"file.txt"}],"properties":{"on-demand-resource-tags":tags}}),
        );
        fs::write(dir.join("file.txt"), name).unwrap();
    }
    run(
        root,
        &[
            "--compile",
            "out",
            "--bundle-identifier",
            "org.example.game",
            "--enable-on-demand-resources",
            "YES",
            "A.xcassets",
        ],
    );
    let base = fs::read(root.join("out/Assets.car")).unwrap();
    assert_eq!(renditions(&base).len(), 1);
    assert!(renditions(&base)[0].1.ends_with(b"Base"));
    let index: Value = plist::from_file(root.join("out/OnDemandResources.plist")).unwrap();
    assert_eq!(
        index["NSBundleResourceRequestTags"]["a"]["NSAssetPacks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let list: Value = plist::from_file(root.join("out/AssetPackManifest.plist")).unwrap();
    let entries = list["resources"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        let path = root.join("out").join(entry["URL"].as_str().unwrap());
        let meta: Value = plist::from_file(path.join("Info.plist")).unwrap();
        assert_eq!(entry["bundleKey"], meta["CFBundleIdentifier"]);
        assert_eq!(entry["isStreamable"], false);
        assert_eq!(entry["primaryContentHash"]["hash"], "2024-01-01T00:00:00Z");
        assert_eq!(
            path.join("Assets.car")
                .metadata()
                .unwrap()
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            1704067200
        );
        let data = fs::read(path.join("Assets.car")).unwrap();
        assert_eq!(
            renditions(&data).len(),
            meta["Tags"].as_array().unwrap().len()
        );
    }
    let spec = json!([{"bundle-path":"external/a.assetpack","bundle-id":"org.example.a","tags":["a"]},{"bundle-path":"external/ab.assetpack","bundle-id":"org.example.ab","tags":["b","a"]}]);
    plist::to_file_binary(root.join("spec.plist"), &spec).unwrap();
    run(
        root,
        &[
            "--compile",
            "with-spec",
            "--asset-pack-output-specifications",
            "spec.plist",
            "A.xcassets",
        ],
    );
    assert_eq!(
        renditions(&fs::read(root.join("external/ab.assetpack/Assets.car")).unwrap()).len(),
        2
    );
    plist::to_file_xml(root.join("spec.plist"), &json!([spec[0]])).unwrap();
    assert!(
        !tool(
            root,
            &[
                "--compile",
                "bad",
                "--asset-pack-output-specifications",
                "spec.plist",
                "A.xcassets"
            ]
        )
        .status
        .success()
    );
    assert!(!root.join("bad/Assets.car").exists());
}

#[test]
fn sticker_localizations_validate_paths_and_track_dependencies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pack = set(
        root,
        "A.xcstickers/Pack.stickerpack",
        json!({"stickers":[{"filename":"Face.sticker"}]}),
    );
    let face = set(
        &pack,
        "Face.sticker",
        json!({"properties":{"filename":"Face.png"}}),
    );
    image::RgbImage::new(32, 32)
        .save(face.join("Face.png"))
        .unwrap();
    fs::write(root.join("Labels.strings"), b"\"Smile\" = \"Sorriso\";").unwrap();
    let compile = |spec: &str, out: &str| {
        tool(
            root,
            &[
                "--compile",
                out,
                "--bundle-identifier",
                "org.example",
                "--export-dependency-info",
                "deps",
                "--output-partial-info-plist",
                "out.plist",
                "--include-partial-info-plist-localizations",
                "NO",
                "--sticker-pack-strings-file",
                spec,
                "A.xcstickers",
            ],
        )
    };
    assert!(compile("Pack:it-IT:Labels.strings", "out").status.success());
    assert!(
        root.join("out/Pack.stickerpack/it-IT.lproj/Pack.strings")
            .is_file()
    );
    let info: Value = plist::from_file(root.join("out.plist")).unwrap();
    assert!(info.get("CFBundleLocalizations").is_none());
    let deps = fs::read(root.join("deps")).unwrap();
    assert!(
        deps.split(|b| *b == 0)
            .any(|p| p.starts_with(&[16]) && p.ends_with(b"Labels.strings"))
    );
    for spec in [
        "Pack:../it:Labels.strings",
        "Pack:it:Missing.strings",
        "Pack:it",
    ] {
        assert!(!compile(spec, "bad").status.success());
        assert!(!root.join("bad").exists());
    }
}

#[test]
fn messages_pack_has_ordered_stickers_animation_and_extension_icons() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pack = set(
        root,
        "Set.xcstickers/Sticker Pack.stickerpack",
        json!({"stickers":[{"filename":"Wave.stickersequence"},{"filename":"Dot.sticker"}],"properties":{"grid-size":"regular"}}),
    );
    let wave = set(
        &pack,
        "Wave.stickersequence",
        json!({"frames":[{"filename":"a.png"},{"filename":"b.png"}],"properties":{"duration-type":"fps","duration":12,"repetitions":2}}),
    );
    let dot = set(
        &pack,
        "Dot.sticker",
        json!({"properties":{"filename":"dot.png"}}),
    );
    let icons = set(
        root,
        "Set.xcstickers/Logo.stickersiconset",
        json!({"images":[{"filename":"icon.png","idiom":"iphone","size":"60x45","scale":"2x"}]}),
    );
    for (dir, file, color) in [
        (&wave, "a.png", 10),
        (&wave, "b.png", 90),
        (&dot, "dot.png", 200),
        (&icons, "icon.png", 180),
    ] {
        image::RgbImage::from_pixel(120, 90, image::Rgb([color, 0, 0]))
            .save(dir.join(file))
            .unwrap();
    }
    let args = [
        "--compile",
        "out",
        "--bundle-identifier",
        "org.example.ext",
        "--include-sticker-content",
        "--app-icon",
        "Logo",
        "--stickers-icon-role",
        "extension",
        "--output-partial-info-plist",
        "out.plist",
        "Set.xcstickers",
    ];
    run(root, &args);
    let info: Value = plist::from_file(root.join("out.plist")).unwrap();
    assert_eq!(info["MSMessagesExtensionStoreIconName"], "Logo");
    assert!(root.join("out/Logo60x45@2x.png").is_file());
    let out = root
        .join("out")
        .join(info["IMStickerPackPath"].as_str().unwrap());
    let meta: Value = plist::from_file(out.join("Info.plist")).unwrap();
    assert_eq!(meta["IMStickerPackLayout"], "MSStickerSizeClassRegular");
    assert_eq!(
        meta["IMStickers"],
        json!([{"IMStickerIdentifier":"Wave.png"},{"IMStickerIdentifier":"dot.png"}])
    );
    let data = fs::read(out.join("Wave.png")).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .unwrap();
    let anim = reader.info().animation_control.unwrap();
    assert_eq!((anim.num_frames, anim.num_plays), (2, 3));
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    for red in [10, 90] {
        reader.next_frame(&mut buf).unwrap();
        assert_eq!(&buf[..4], &[red, 0, 0, 255]);
    }
    set(
        &pack,
        "Dot.sticker",
        json!({"properties":{"filename":"../escape.png"}}),
    );
    assert!(!tool(root, &args).status.success());
}

#[test]
fn icon_composer_preserves_automatic_and_system_gradients_and_fractional_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("Logo.icon");
    fs::create_dir_all(dir.join("Assets")).unwrap();
    fs::write(dir.join("Assets/shape.svg"),r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#).unwrap();
    let mut spec = json!({"color-space-for-untagged-svg-colors":"display-p3","features":["specular-location","refractivity"],
    "fill-specializations":[{"appearance":"light","value":{"automatic-gradient":"srgb:1,0,0,1"}},{"appearance":"dark","value":"system-dark"},{"appearance":"tinted","value":"system-light"}],
    "groups":[{"position":{"scale":1.25},"layers":[{"image-name":"shape.svg","position":{"translation-in-points":[0.0,1.0]}}]}]});
    let args = [
        "--compile",
        "out",
        "--standalone-icon-behavior",
        "none",
        "--target-device",
        "iphone",
        "--app-icon",
        "Logo",
        "Logo.icon",
    ];
    fs::write(dir.join("icon.json"), spec.to_string()).unwrap();
    run(root, &args);
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    let mut kinds = vec![];
    for (k, v) in rows {
        match k[k.len() - 2] {
            247 => {
                let payload = &v[184 + le(v, 168)..];
                assert_eq!(&payload[..4], b"ARGG");
                kinds.push((le(payload, 4), le(payload, 8)));
                assert_eq!(le(payload, 16), 0.5f32.to_bits() as usize);
            }
            246 => assert_eq!([204, 208, 212, 216].map(|i| le(v, i)), [505, 507, 12, 12]),
            181 => {
                assert_eq!(&v[24..28], b" GVS");
                assert_eq!(le(v, 28), 3);
            }
            220 if le(v, 12) == 1024 => {
                let px = common::pixels(v);
                let top = &px[..4];
                let bottom = &px[1023 * 4096..1023 * 4096 + 4];
                match k[0] {
                    0 => assert_eq!(
                        (top, bottom),
                        (&[64, 64, 255, 255][..], &[0, 0, 255, 255][..])
                    ),
                    1 => assert_eq!((top[0], bottom[0]), (49, 20)),
                    10 => assert_eq!((top[0], bottom[0]), (255, 236)),
                    _ => panic!("unexpected icon appearance"),
                }
            }
            _ => {}
        }
    }
    kinds.sort();
    assert_eq!(kinds, [(1, 0), (2, 1), (2, 1)]);
    spec["features"] = json!(["unknown-effect"]);
    fs::write(dir.join("icon.json"), spec.to_string()).unwrap();
    assert!(!tool(root, &args).status.success());
}
#[test]
fn glass_metadata_keeps_materials_separate_from_pixels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("Logo.icon");
    fs::create_dir_all(dir.join("Assets")).unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([30, 60, 90]))
        .save(dir.join("Assets/chip.png"))
        .unwrap();
    let spec = json!({"fill":{"solid":"srgb:1,1,1,1"},"groups":[{
        "hidden-specializations":[{"appearance":"dark","value":true}],
        "specular":"inside","lighting":"individual","blur-material":0.25,
        "translucency":{"enabled":true,"value":0.375},
        "refractivity":{"enabled":true,"strength":0.75,"depth":0.125},
        "layers":[{"image-name":"chip.png","glass":true}]}]});
    fs::write(dir.join("icon.json"), spec.to_string()).unwrap();
    run(
        root,
        &[
            "--compile",
            "out",
            "--standalone-icon-behavior",
            "none",
            "--target-device",
            "iphone",
            "--app-icon",
            "Logo",
            "Logo.icon",
        ],
    );
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    let at = |part: u8, appearance: u8| {
        rows.iter()
            .find(|(k, _)| k[0] == appearance && k[k.len() - 2] == part)
            .unwrap()
            .1
    };
    let group = at(246, 4);
    let stack = at(245, 4);
    let record = |data: &[u8], tag: usize| {
        let mut i = 184;
        while i < 184 + le(data, 168) {
            if le(data, i) == tag {
                return i + 16;
            }
            i += 8 + le(data, i + 4);
        }
        panic!("missing TLV {tag}");
    };
    assert_eq!(le(group, 36), 1020);
    assert_eq!(le(group, record(group, 1020)), 1);
    let node = record(stack, 1020) + 13;
    assert_eq!(le(stack, node), 2);
    assert_eq!(le(stack, node + 4), 0.25f32.to_bits() as usize);
    let effect = record(stack, 1021) + 20;
    assert_eq!(le(stack, effect), 1);
    assert_eq!(le(stack, effect + 4), 0.375f32.to_bits() as usize);
    assert_eq!(le(stack, effect + 16), 1);
    let refraction = record(stack, 1022) + 12;
    assert_eq!(le(stack, refraction), 0.75f32.to_bits() as usize);
    assert_eq!(le(stack, refraction + 4), 0.125f32.to_bits() as usize);
    let hidden = at(246, 1);
    assert_eq!(le(hidden, record(hidden, 1020)), 0);
    let dark = at(245, 1);
    assert_eq!(le(dark, record(dark, 1012) + 48 + 24), 0);
    assert_eq!(
        le(stack, record(stack, 1012) + 48 + 24),
        1f32.to_bits() as usize
    );
    let dark_icon = rows
        .iter()
        .find(|(k, v)| k[0] == 1 && k[k.len() - 2] == 220 && le(v, 12) == 1024)
        .unwrap()
        .1;
    assert!(common::pixels(dark_icon).iter().all(|v| *v == 255));
    let flattened = rows
        .iter()
        .find(|(k, v)| k[0] == 0 && k[k.len() - 2] == 220 && le(v, 12) == 1024)
        .unwrap()
        .1;
    let fallback = common::pixels(flattened);
    let at_center = (512 * 1024 + 512) * 4;
    let lit = &fallback[at_center..at_center + 4];
    // Equidistant from the top and bottom edges, with increasing translucency.
    assert!(fallback[at_center + 4096] > fallback[at_center - 8192]);
    assert!(
        lit[0] > 90 && lit[1] > 60 && lit[2] > 30 && lit[3] == 255,
        "{lit:?}"
    );
    let px = common::pixels(at(181, 0));
    let frame = record(group, 1012);
    assert_eq!(
        [4, 8, 12, 16].map(|i| le(group, frame + i)),
        [508, 508, 8, 8]
    );
    assert_eq!(px.len(), 8 * 8 * 4);
    let center = 4 * (4 * 8 + 4);
    assert_eq!(&px[center..center + 4], &[90, 60, 30, 255]);
    let mut outside = spec;
    outside["groups"][0]["specular"] = json!("outside");
    fs::write(dir.join("icon.json"), outside.to_string()).unwrap();
    run(
        root,
        &[
            "--compile",
            "external",
            "--standalone-icon-behavior",
            "none",
            "--target-device",
            "iphone",
            "--app-icon",
            "Logo",
            "Logo.icon",
        ],
    );
    let external = fs::read(root.join("external/Assets.car")).unwrap();
    let rows = renditions(&external);
    let icon = rows
        .iter()
        .find(|(k, v)| k[0] == 0 && k[k.len() - 2] == 220 && le(v, 12) == 1024)
        .unwrap()
        .1;
    let pixels = common::pixels(icon);
    let edge = 4 * (512 * 1024 + 507);
    assert_eq!(fallback[edge], 255);
    assert!(pixels[edge] < fallback[edge]);
}

#[test]
fn remote_pack_urls_and_priority_match_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, tags) in [
        ("A", vec!["level 1"]),
        ("B", vec!["level 2"]),
        ("C", vec!["level 2", "start"]),
        ("D", vec!["bonus"]),
    ] {
        let dir = set(
            root,
            &format!("A.xcassets/{name}.dataset"),
            json!({"data":[{"filename":"part.txt"}],"properties":{"on-demand-resource-tags":tags}}),
        );
        fs::write(dir.join("part.txt"), name).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .env("PATH", "")
        .env(
            "ON_DEMAND_RESOURCES_PREFETCH_ORDER",
            r#""level 1" "level 2""#,
        )
        .env("ON_DEMAND_RESOURCES_INITIAL_INSTALL_TAGS", "start")
        .env(
            "ASSET_PACK_MANIFEST_URL_PREFIX",
            "https://example.invalid/get?pack=",
        )
        .args([
            "--compile",
            "out",
            "--bundle-identifier",
            "org.example.game",
            "--enable-on-demand-resources",
            "YES",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let manifest: Value = plist::from_file(root.join("out/AssetPackManifest.plist")).unwrap();
    let resources = manifest["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 4);
    for entry in resources {
        let url = entry["URL"].as_str().unwrap();
        let file = url
            .strip_prefix("https://example.invalid/get?pack=")
            .unwrap();
        assert!(!file.contains(' '));
        let dir = root
            .join("out/OnDemandResources")
            .join(file.replace("%20", " "));
        let meta: Value = plist::from_file(dir.join("Info.plist")).unwrap();
        assert_eq!(entry["bundleKey"], meta["CFBundleIdentifier"]);
        assert_eq!(entry["isStreamable"], true);
        assert_eq!(entry["downloadPriority"], meta["Priority"]);
        if file.contains("bonus") {
            assert!(entry.get("downloadPriority").is_none());
        } else {
            let expected = if file.contains("start") {
                1.0
            } else if file.contains("level%201") {
                0.95
            } else {
                0.05
            };
            assert!((meta["Priority"].as_f64().unwrap() - expected).abs() < 1e-12);
        }
    }
}
