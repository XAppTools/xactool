use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn tool(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xactool"));
    cmd.current_dir(root).args([
        "--platform",
        "iphoneos",
        "--minimum-deployment-target",
        "16.0",
        "--output-format",
        "human-readable-text",
    ]);
    cmd
}
fn set(root: &Path, name: &str, data: Value) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Contents.json"), data.to_string()).unwrap();
    dir
}
mod common;

#[test]
fn sample_matches_xcode_rendition_key() {
    // Public AssetsSample fixture in matinzd/paron, aac3ec4.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let img = set(
        root,
        "Assets.xcassets/Sample.imageset",
        json!({"images":[{"filename":"sample.png","scale":"1x","idiom":"universal"}]}),
    );
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
        .save(img.join("sample.png"))
        .unwrap();
    assert!(
        tool(root)
            .args(["--compile", "out", "Assets.xcassets"])
            .status()
            .unwrap()
            .success()
    );
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].0,
        &[0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 72, 32, 85, 0, 181, 0]
    );
}
use common::*;
#[test]
fn padded_bgra_chunks_and_device_specific_colors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let img = set(
        root,
        "A.xcassets/Badge.imageset",
        json!({"images":[{"filename":"badge.png","scale":"2x","display-gamut":"display-P3"}]}),
    );
    image::RgbaImage::from_pixel(1, 3, image::Rgba([255, 0, 50, 128]))
        .save(img.join("badge.png"))
        .unwrap();
    let color = json!({"color-space":"display-p3","components":{"red":"0xff","green":"128","blue":"0.2","alpha":"1.0"}});
    set(
        root,
        "B.xcassets/Accent.colorset",
        json!({"colors":[{"idiom":"universal","color":{"reference":"systemRedColor"}},{"idiom":"ipad","color":color},{"idiom":"iphone","color":color},{"color":{"reference":"systemBlueColor"},"appearances":[{"appearance":"contrast","value":"high"},{"appearance":"luminosity","value":"dark"}]}]}),
    );
    let mut cmd = tool(root);
    cmd.args([
        "--target-device",
        "ipad",
        "--compile",
        "out",
        "--export-dependency-info",
        "deps",
        "A.xcassets",
        "B.xcassets",
    ]);
    assert!(cmd.status().unwrap().success());
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&data);
    assert_eq!(rows.len(), 3);
    let (key, bitmap) = rows.iter().find(|r| &r.1[24..28] == b"BGRA").unwrap();
    assert_eq!(key[4], 2);
    assert_eq!(le(bitmap, 28), 2);
    let mut row = vec![25, 0, 128, 128];
    row.resize(32, 0);
    assert_eq!(pixels(bitmap), row.repeat(3));
    let (key, c) = rows.iter().find(|r| r.0[6] == 2).unwrap();
    assert_eq!(key[0], 0);
    assert_eq!(&c[212..216], b"RLOC");
    assert_eq!(le(c, 220), 3);
    for (i, v) in [1.0, 128.0 / 255.0, f64::from(0.2f32), 1.0]
        .iter()
        .enumerate()
    {
        assert_eq!(c[228 + i * 8..236 + i * 8], v.to_le_bytes());
    }
    assert!(
        rows.iter()
            .any(|(k, c)| k[0] == 3 && c.ends_with(b"systemBlueColor"))
    );
    assert!(
        fs::read(root.join("deps"))
            .unwrap()
            .starts_with(b"\0actool-25509\0\x10")
    );
    assert!(cmd.status().unwrap().success());
    assert_eq!(fs::read(root.join("out/Assets.car")).unwrap(), data);
}
#[test]
fn svg_and_jpeg_preserve_sources_and_generate_scaled_bitmaps() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 3"><rect width="2" height="3" fill="red"/></svg>"#;
    let dir = set(
        root,
        "A.xcassets/S.imageset",
        json!({"images":[{"filename":"s.svg"}]}),
    );
    fs::write(dir.join("s.svg"), svg).unwrap();
    let jpg = set(
        root,
        "A.xcassets/J.imageset",
        json!({"images":[{"filename":"j.jpg","scale":"2x"}]}),
    )
    .join("j.jpg");
    image::RgbImage::new(4, 6).save(&jpg).unwrap();
    assert!(
        tool(root)
            .args(["--compile", "out", "A.xcassets"])
            .status()
            .unwrap()
            .success()
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    let mut scales = vec![];
    for (key, c) in rows {
        match &c[24..28] {
            b" GVS" => {
                assert_eq!((key[4], key[key.len() - 2]), (0, 181));
                let mut raw = vec![];
                lzfse_rust::decode_bytes(&c[224..], &mut raw).unwrap();
                assert_eq!(raw, svg);
            }
            b"GEPJ" => {
                assert_eq!(le(c, 20), 200);
                assert_eq!(&c[288..], fs::read(&jpg).unwrap());
            }
            b"BGRA" => {
                let s = key[4] as usize;
                scales.push(s);
                assert_eq!((le(c, 12), le(c, 16)), (s * 2, s * 3));
                assert_eq!(&pixels(c)[..4], &[0, 0, 255, 255]);
            }
            _ => panic!("Unexpected pixel format"),
        }
    }
    scales.sort();
    assert_eq!(scales, [1, 2, 3]);
}
#[test]
fn swift_namespaces_and_objc_index_work_without_decoding_pixels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    set(
        root,
        "A.xcassets/Brand",
        json!({"properties":{"provides-namespace":true}}),
    );
    for leaf in ["Red Color", "RedColor", "class", "1 Icon"] {
        set(
            root,
            &format!("A.xcassets/Brand/{leaf}.colorset"),
            json!({"colors":[{"idiom":"universal"}]}),
        );
    }
    set(
        root,
        "A.xcassets/HTTPServer Image.imageset",
        json!({"images":[{"filename":"missing.png"}]}),
    );
    for v in ["16", "17"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xactool"));
        let result = cmd
            .current_dir(root)
            .args([
                "--platform",
                "iphonesimulator",
                "--minimum-deployment-target",
                v,
                "--generate-swift-asset-symbols",
                "out.swift",
                "--generate-objc-asset-symbols",
                "out.h",
                "--generate-asset-symbol-index",
                "out.plist",
                "--bundle-identifier",
                "org.example.app",
                "A.xcassets",
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        let swift = fs::read_to_string(root.join("out.swift")).unwrap();
        for text in [
            "enum Brand",
            "static let red =",
            "already exists",
            "static let `class`",
            "static let _1Icon",
            "static let httpServer",
        ] {
            assert!(swift.contains(text), "{text}");
        }
        assert_eq!(swift.contains("struct ImageResource:"), v == "16");
        assert_eq!(
            swift.contains("extension DeveloperToolsSupport.ImageResource"),
            v == "17"
        );
        let header = fs::read_to_string(root.join("out.h")).unwrap();
        assert!(
            header.contains("org.example.app") && header.contains("ACImageNameHTTPServerImage")
        );
        let index: Value = plist::from_file(root.join("out.plist")).unwrap();
        assert_eq!(index["images"][0]["swiftSymbol"], "httpServer");
        assert_eq!(index["colors"].as_array().unwrap().len(), 4);
    }
}
#[test]
fn rejects_broken_assets_without_publishing_a_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for file in [
        "../outside.png",
        "broken.heic",
        "broken.svg",
        "broken.png",
        "missing.pdf",
    ] {
        let dir = set(
            root,
            "A.xcassets/Bad.imageset",
            json!({"images":[{"filename":file}]}),
        );
        fs::write(dir.join(file), b"invalid").unwrap();
        let output = tool(root)
            .args(["--compile", "out", "A.xcassets"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Bad.imageset"));
        assert!(!root.join("out/Assets.car").exists());
    }
}
#[test]
fn heif_preserves_the_primary_image_orientation_and_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = include_bytes!("Rotated.heic");
    let dir = set(
        root,
        "Assets.xcassets/Photo.imageset",
        json!({"images":[{"filename":"Rotated.heic","scale":"2x"}]}),
    );
    fs::write(dir.join("Rotated.heic"), data).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .args([
            "--output-format",
            "binary1",
            "--compile",
            "out",
            "Assets.xcassets",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    let report: Value = plist::from_bytes(&result.stdout).unwrap();
    assert!(
        report["com.apple.actool.compilation-results"]["output-files"][0]
            .as_str()
            .unwrap()
            .ends_with("Assets.car")
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 1);
    let (key, csi) = rows[0];
    assert_eq!(key[10], 2);
    assert_eq!(&csi[24..28], b"FIEH");
    assert_eq!((le(csi, 204), le(csi, 208), le(csi, 272)), (60, 30, 6));
    assert_eq!(&csi[288..], data);
}

#[test]
fn compiler_reports_invalid_catalogs_as_plist_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    set(root, "Assets.xcassets/Raw.textureset", json!({"data":[]}));
    let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .args(["--compile", "out", "Assets.xcassets"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let report: Value = plist::from_bytes(&result.stdout).unwrap();
    let detail = report["com.apple.actool.errors"][0]["description"]
        .as_str()
        .unwrap();
    assert!(detail.contains("Raw.textureset") && detail.contains("Unsupported"));
}

#[test]
fn icon_compression_uses_gray_runs_and_partial_chunks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/AppIcon.appiconset",
        json!({"images":[
            {"filename":"small.png","idiom":"ipad","size":"40x40","scale":"1x"},
            {"filename":"large.png","idiom":"ipad","size":"76x76","scale":"2x"},
            {"filename":"color.png","idiom":"iphone","size":"20x20","scale":"2x"},
            {"filename":"store.png","idiom":"ios-marketing","size":"1024x1024","scale":"1x"}
        ]}),
    );
    image::RgbaImage::from_fn(40, 40, |x, _| {
        let g = if x < 5 { 80 } else { 200 };
        image::Rgba([g, g, g, 128])
    })
    .save(dir.join("small.png"))
    .unwrap();
    image::GrayImage::from_fn(152, 152, |_, y| image::Luma([y as u8]))
        .save(dir.join("large.png"))
        .unwrap();
    image::RgbaImage::from_pixel(40, 40, image::Rgba([1, 2, 3, 255]))
        .save(dir.join("color.png"))
        .unwrap();
    image::GrayImage::new(1024, 1024)
        .save(dir.join("store.png"))
        .unwrap();
    for platform in ["iphoneos", "iphonesimulator"] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_xactool"))
                .current_dir(root)
                .args([
                    "--platform",
                    platform,
                    "--compile",
                    platform,
                    "--app-icon",
                    "AppIcon",
                    "A.xcassets"
                ])
                .status()
                .unwrap()
                .success()
        );
        let bytes = fs::read(root.join(platform).join("Assets.car")).unwrap();
        let rows = renditions(&bytes);
        let icon = |name: &str| {
            rows.iter()
                .find(|(_, v)| v[40..].starts_with(name.as_bytes()))
                .unwrap()
                .1
        };
        let store: Vec<_> = rows
            .iter()
            .filter(|(_, v)| v[40..].starts_with(b"store.png"))
            .collect();
        assert_eq!(store.len(), 1);
        assert_eq!(store[0].0[6], 6);
        assert!(rows.iter().any(|(k, v)| k[6] == 6 && le(v, 36) == 1010));
        let small = icon("small.png");
        assert_eq!(&small[24..28], b" 8AG");
        let p = &small[184 + le(small, 168)..];
        assert_eq!((le(p, 4), le(p, 8), le(p, 16)), (0, 1, 3));
        assert!((0..40).all(|y| le(p, 28 + 4 * y) == 172));
        assert_eq!(le(p, 188), 5);
        assert_eq!(&p[192..202], &[40, 128].repeat(5));
        assert_eq!(le(p, 202), 0x80000023);
        assert_eq!(&p[206..], &[100, 128]);
        let large = icon("large.png");
        let p = &large[184 + le(large, 168)..];
        assert_eq!((le(p, 4), le(p, 8), le(p, 12)), (3, 4, 4));
        let mut pos = 16;
        for rows in [50, 50, 50, 2] {
            assert_eq!(le(p, pos + 12), rows);
            pos += 20 + le(p, pos + 16);
        }
        let raw = pixels(large);
        assert_eq!(raw.len(), 320 * 152);
        for (y, row) in raw.chunks_exact(320).enumerate() {
            assert_eq!(&row[..304], &[y as u8, 255].repeat(152));
            assert_eq!(&row[304..], &[0; 16]);
        }
        let color = icon("color.png");
        let p = &color[184 + le(color, 168)..];
        assert_eq!((le(p, 4), le(p, 8), le(p, 12)), (2, 4, p.len() - 16));
        let mut raw = vec![];
        lzfse_rust::decode_bytes(&p[16..], &mut raw).unwrap();
        assert_eq!(raw, [3, 2, 1, 255].repeat(1600));
    }
}

#[test]
fn master_icon_sizes_and_plist_follow_target_devices() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/AppIcon.appiconset",
        json!({"images":[{"filename":"icon.png","idiom":"universal","size":"1024x1024","platform":"ios"}]}),
    );
    let image = image::RgbaImage::from_fn(1024, 1024, |x, _| {
        image::Rgba(if x < 512 {
            [255, 0, 0, 0]
        } else {
            [0, 255, 0, 255]
        })
    });
    image.save(dir.join("icon.png")).unwrap();
    assert!(
        tool(root)
            .args([
                "--target-device",
                "ipad",
                "--compile",
                "out",
                "--app-icon",
                "AppIcon",
                "--output-partial-info-plist",
                "out.plist",
                "A.xcassets"
            ])
            .status()
            .unwrap()
            .success()
    );
    let plist: Value = plist::from_file(root.join("out.plist")).unwrap();
    assert_eq!(
        plist["CFBundleIcons~ipad"]["CFBundlePrimaryIcon"]["CFBundleIconFiles"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert!(plist["CFBundleIcons"]["CFBundlePrimaryIcon"].is_null());
    let pad = image::open(root.join("out/AppIcon83.5x83.5@2x.png"))
        .unwrap()
        .into_rgba8();
    assert_eq!(pad.dimensions(), (167, 167));
    assert_eq!(pad.get_pixel(83, 0).0, [0, 255, 0, 128]);
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 11);
    assert_eq!(rows.iter().filter(|(_, v)| le(v, 36) == 12).count(), 10);
    assert!(rows.iter().all(|(k, _)| k[6] == 2));
    let sizes = rows.iter().find(|(_, v)| le(v, 36) == 1010).unwrap().1;
    assert_eq!(le(sizes, 184 + le(sizes, 168) + 8), 6);
    let active = tool(root)
        .args([
            "--filter-for-device-model",
            "iPhone15,2",
            "--compile",
            "active",
            "--app-icon",
            "AppIcon",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        active.status.success(),
        "{}",
        String::from_utf8_lossy(&active.stderr)
    );
    let bytes = fs::read(root.join("active/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 6);
    assert_eq!(
        rows.iter()
            .filter(|(k, v)| k[4] == 3 && k[6] == 1 && le(v, 36) == 12)
            .count(),
        4
    );
    assert!(root.join("active/AppIcon60x60@3x.png").is_file());
    assert!(!root.join("active/AppIcon60x60@2x.png").exists());
}

#[test]
fn mixed_catalog_metadata_and_target_selection_are_independent_of_car_encoding() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    set(
        root,
        "A.xcassets/Accent.colorset",
        json!({"colors":[{"color":{"reference":"systemRedColor"}}]}),
    );
    for (name, field, file, tag) in [
        ("Cube.cubetextureset", "textures", "Face.mipmapset", "sky"),
        (
            "Albedo.textureset",
            "textures",
            "Universal.mipmapset",
            "sky",
        ),
        (
            "Markers.arresourcegroup",
            "resources",
            "Poster.arreferenceimage",
            "ar",
        ),
        ("Detail.mipmapset", "levels", "base.png", "levels"),
    ] {
        set(
            root,
            &format!("A.xcassets/{name}"),
            json!({(field):[{"filename":file,"idiom":"ipad"}],"properties":{"on-demand-resource-tags":[tag]}}),
        );
    }
    let report = tool(root)
        .args(["--print-asset-tag-combinations", "A.xcassets"])
        .output()
        .unwrap();
    assert!(report.status.success());
    assert_eq!(
        String::from_utf8(report.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .collect::<Vec<_>>(),
        ["ar", "levels", "sky"]
    );
    let symbols = tool(root)
        .args([
            "--generate-swift-asset-symbols",
            "Generated.swift",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(symbols.status.success());
    let swift = fs::read_to_string(root.join("Generated.swift")).unwrap();
    assert!(swift.contains("static let accent"));
    assert!(!swift.contains("static let albedo"));
    let phone = tool(root)
        .args([
            "--target-device",
            "iphone",
            "--compile",
            "phone",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        phone.status.success(),
        "{}",
        String::from_utf8_lossy(&phone.stderr)
    );
    let bytes = fs::read(root.join("phone/Assets.car")).unwrap();
    assert_eq!(renditions(&bytes).len(), 1);
    let pad = tool(root)
        .args(["--target-device", "ipad", "--compile", "pad", "A.xcassets"])
        .output()
        .unwrap();
    assert!(!pad.status.success());
    let error = String::from_utf8(pad.stderr).unwrap();
    for name in [
        "Cube.cubetextureset",
        "Albedo.textureset",
        "Markers.arresourcegroup",
        "Detail.mipmapset",
    ] {
        assert!(error.contains(name));
    }
    assert!(!root.join("pad/Assets.car").exists());
}

#[test]
fn multipage_tiff_payloads_are_deterministic() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..513u16 {
        let dir = set(
            root,
            &format!("A.xcassets/R{i}.imageset"),
            json!({"images":[{"filename":"sample.tiff","scale":"1x"}]}),
        );
        image::RgbaImage::from_pixel(2, 1, image::Rgba([i as u8, (i >> 8) as u8, 75, 255]))
            .save(dir.join("sample.tiff"))
            .unwrap();
    }
    let compile = |out: &str| {
        let result = tool(root)
            .args(["--compile", out, "A.xcassets"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result);
        fs::read(root.join(out).join("Assets.car")).unwrap()
    };
    let data = compile("first");
    assert_eq!(data, compile("second"));
    let mut seen = std::collections::BTreeSet::new();
    for (_, value) in renditions(&data) {
        let px = pixels(value);
        assert_eq!(px[0], 75);
        assert_eq!(px[3], 255);
        assert_eq!(px[..4], px[4..8]);
        assert!(seen.insert(u16::from_be_bytes([px[1], px[2]])));
    }
    assert!(seen.into_iter().eq(0..513));
}

#[test]
fn template_intent_preserves_alpha_across_chunks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for intent in ["template", "original", "default"] {
        let dir = set(
            root,
            &format!("A.xcassets/{intent}.imageset"),
            json!({"properties":{"template-rendering-intent":intent},"images":[{"filename":"pixel.png","scale":"1x"}]}),
        );
        let mut img = image::RgbaImage::from_pixel(1, 3, image::Rgba([255, 0, 0, 255]));
        img[(0, 2)] = image::Rgba([255, 0, 0, 128]);
        img.save(dir.join("pixel.png")).unwrap();
    }
    assert!(
        tool(root)
            .args(["--compile", "out", "A.xcassets"])
            .status()
            .unwrap()
            .success()
    );
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let mut flags = Vec::new();
    for (_, v) in renditions(&data) {
        flags.push(le(v, 8));
        assert_eq!(le(v, 184 + le(v, 168) + 4), 1);
        let rgba = pixels(v);
        assert_eq!(rgba[..4], [0, 0, 255, 255]);
        assert_eq!(rgba[64..68], [0, 0, 128, 128]);
    }
    flags.sort();
    assert_eq!(flags, [0, 8, 16]);
}

#[test]
fn slot_rendering_and_unsupported_selectors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let name = "Set.xcassets/Flag.imageset";
    let set_dir = set(
        root,
        name,
        json!({"properties":{"template-rendering-intent":"original"},"images":[{"filename":"art.png","template-rendering-intent":"template"}]}),
    );
    image::RgbaImage::new(1, 1)
        .save(set_dir.join("art.png"))
        .unwrap();
    let compile = |out: &str| {
        tool(root)
            .args(["--compile", out, "Set.xcassets"])
            .output()
            .unwrap()
    };
    assert!(compile("good").status.success());
    let data = fs::read(root.join("good/Assets.car")).unwrap();
    assert_eq!(le(renditions(&data)[0].1, 8), 8);
    for (key, value) in [
        ("resizing", json!({"mode":"9-part"})),
        ("memory", json!("2MB")),
        ("graphics-feature-set", json!("metal9v9")),
        ("compression-type", json!("gpu-optimized-invalid")),
        ("width-class", json!("wide")),
        ("height-class", json!("tall")),
        ("alignment-insets", json!({"top":1})),
        ("locale", json!("../it")),
    ] {
        set(
            root,
            name,
            json!({"images":[{"filename":"art.png",(key):value}]}),
        );
        let result = compile("bad");
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(key));
        assert!(!root.join("bad/Assets.car").exists());
    }
}

#[test]
fn gpu_image_profiles_decode_with_an_independent_astc_reader() {
    use astc_decode::{Footprint, astc_decode};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let name = "A.xcassets/Picture.imageset";
    let mut sizes = Vec::new();
    for (mode, side, footprint) in [
        ("gpu-optimized-best", 4usize, Footprint::ASTC_4X4),
        ("gpu-optimized-smallest", 8, Footprint::ASTC_8X8),
    ] {
        let dir = set(
            root,
            name,
            json!({"images":[{"filename":"art.png","compression-type":mode,"scale":"2x"}]}),
        );
        let input = image::RgbaImage::from_fn(129, 65, |x, y| {
            image::Rgba(if x < 64 {
                [200, 100, 50, 128]
            } else if y < 32 {
                [0, 255, 0, 255]
            } else {
                [0, 0, 255, 255]
            })
        });
        input.save(dir.join("art.png")).unwrap();
        let run = |model: &str| {
            tool(root)
                .args([
                    "--compile",
                    "out",
                    "--enable-incremental-distill",
                    "YES",
                    "--filter-for-device-model",
                    model,
                    "A.xcassets",
                ])
                .output()
                .unwrap()
        };
        let out = run("iPhone15,2");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = fs::read(root.join("out/Assets.car")).unwrap();
        let rows = renditions(&bytes);
        assert_eq!(rows.len(), 1);
        let csi = rows[0].1;
        let p = &csi[184 + le(csi, 168)..];
        assert_eq!(&p[..4], b"MLEC");
        assert_eq!((le(p, 4), le(p, 8), le(p, 12)), (0, 7, p.len() - 16));
        assert_eq!(le(p, 16), 1);
        assert_eq!(le(p, 20), p.len() - 28);
        let mut file = vec![];
        lzfse_rust::decode_bytes(&p[28..], &mut file).unwrap();
        assert_eq!(le(p, 24), file.len());
        assert_eq!(
            file.len(),
            16 + 129usize.div_ceil(side) * 65usize.div_ceil(side) * 16
        );
        sizes.push(file.len());
        assert_eq!(
            &file[..16],
            &[
                0x13, 0xab, 0xa1, 0x5c, side as u8, side as u8, 1, 129, 0, 0, 65, 0, 0, 1, 0, 0
            ]
        );
        let mut count = 0;
        astc_decode(&file[16..], 129, 65, footprint, |x, y, pixel| {
            let expected = if x < 64 {
                [100u8, 50, 25, 128]
            } else if y < 32 {
                [0, 255, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            assert_eq!(pixel, expected, "at {x},{y}");
            count += 1;
        })
        .unwrap();
        assert_eq!(count, 129 * 65);
        assert!(!run("iPhone6,1").status.success());
    }
    assert!(sizes[0] > sizes[1]);
    // A single, nonconstant block also exercises the raw wrapper and weight order.
    let set = set(
        root,
        name,
        json!({"images":[{"filename":"gradient.tiff","compression-type":"gpu-optimized-best"}]}),
    );
    let ramp = image::RgbaImage::from_fn(4, 4, |x, y| {
        let v = [0, 84, 171, 255][((x + y) % 4) as usize];
        image::Rgba([v, v, v, 255])
    });
    ramp.save(set.join("gradient.tiff")).unwrap();
    let result = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let v = renditions(&bytes)[0].1;
    let payload = &v[184 + le(v, 168)..];
    assert_eq!(le(payload, 4), 2);
    assert_eq!(le(payload, 16), 0);
    assert!(astc_decode::astc_decode_block(
        payload[44..].try_into().unwrap(),
        Footprint::ASTC_4X4,
        |x, y, p| {
            let expected = ramp[(x, y)][0];
            assert!(p[0].abs_diff(expected) <= 1, "{x},{y}: {p:?}");
            assert_eq!(p, [p[0], p[0], p[0], 255]);
        }
    ));
}

#[test]
fn filtered_locales_match_car_keys_and_plist() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Words.dataset",
        json!({"data":[
            {"filename":"base.txt"},{"filename":"it.txt","locale":"it"},
            {"filename":"absent.txt","locale":"de"}
        ]}),
    );
    fs::write(dir.join("base.txt"), "Hello").unwrap();
    fs::write(dir.join("it.txt"), "Ciao").unwrap();
    let out = tool(root)
        .args([
            "--compile",
            "out",
            "--include-language",
            "it",
            "--output-partial-info-plist",
            "out.plist",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info: Value = plist::from_file(root.join("out.plist")).unwrap();
    assert_eq!(info["CFBundleLocalizations"], json!(["it"]));
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let vars = variables(&data);
    let leaf = block(&data, be(vars["LOCALIZATIONKEYS"], 8));
    assert_eq!(block(&data, be(leaf, 16)), b"it");
    let id = block(&data, be(leaf, 12));
    let rows = renditions(&data);
    assert_eq!(rows.len(), 2);
    assert_eq!(&rows[0].0[2..4], &[0, 0]);
    assert!(rows[0].1.ends_with(b"Hello"));
    assert_eq!(&rows[1].0[2..4], id);
    assert!(rows[1].1.ends_with(b"Ciao"));
}

#[test]
fn sliced_bitmap_rectangles_caps_and_alignment_metrics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Frame.imageset",
        json!({"images":[
            {"filename":"frame.png","scale":"1x","resizing":{"mode":"9-part","cap-insets":{"left":1,"right":2,"top":2,"bottom":1},"center":{"mode":"stretch","width":2,"height":1}}},
            {"filename":"frame.png","scale":"2x","alignment-insets":{"left":1,"top":2,"right":3,"bottom":4}},
            {"filename":"frame.png","scale":"3x","resizing":{"mode":"3-part-vertical","cap-insets":{"top":2,"bottom":1},"center":{"mode":"tile","height":2}}}
        ]}),
    );
    image::RgbaImage::from_fn(8, 9, |x, y| image::Rgba([x as u8, y as u8, 0, 255]))
        .save(dir.join("frame.png"))
        .unwrap();
    let out = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&data);
    assert_eq!(rows.len(), 3);
    let nine = rows[0].1;
    assert_eq!(
        [le(nine, 36), le(nine, 12), le(nine, 16), le(nine, 192)],
        [31, 5, 4, 9]
    );
    let rect = |i: usize| std::array::from_fn::<_, 4, _>(|j| le(nine, 196 + i * 16 + 4 * j));
    assert_eq!(rect(0), [0, 2, 1, 2]);
    assert_eq!(rect(4), [1, 1, 2, 1]);
    assert_eq!(rect(8), [3, 0, 2, 1]);
    let px = pixels(nine);
    for (row, y) in [0, 1, 2, 8].into_iter().enumerate() {
        for (column, x) in [0, 1, 2, 6, 7].into_iter().enumerate() {
            let i = row * 32 + column * 4;
            assert_eq!(px[i..i + 4], [0, y, x, 255]);
        }
    }
    let aligned = rows[1].1;
    assert_eq!(
        std::array::from_fn::<_, 9, _>(|i| le(aligned, 212 + 4 * i)),
        [1003, 28, 1, 1, 2, 3, 4, 4, 3]
    );
    assert_eq!(le(rows[2].1, 36), 23);
    assert_eq!(le(rows[2].1, 192), 3);
}

#[test]
fn metal_explicit_formats_and_standalone_mips() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let formats = [
        ("r-8-unorm", 10, 8),
        ("rg-8-unorm", 30, 16),
        ("rgba-8-unorm", 70, 32),
        ("rgba-8-unorm-sRGB", 71, 32),
        ("r-16-float", 25, 16),
        ("rg-16-float", 65, 32),
        ("rgba-16-float", 115, 64),
        ("rbg-10-extended-range-sRGB", 555, 32),
        ("astc-4x4", 204, 32),
        ("astc-4x4-sRGB", 186, 32),
        ("astc-8x8", 212, 16),
        ("astc-8x8-sRGB", 194, 16),
    ];
    for (name, _, _) in formats.into_iter().chain([("Standalone", 0, 0)]) {
        let dir = if name == "Standalone" {
            root.join("A.xcassets/Standalone.mipmapset")
        } else {
            set(root,&format!("A.xcassets/{name}.textureset"),json!({"textures":[{"filename":"Map.mipmapset","pixel-format":name}],"properties":{"interpretation":"data"}})).join("Map.mipmapset")
        };
        set(
            &dir,
            "",
            json!({"levels":[{"filename":"source.png","mipmap-level":"base"}],"properties":{"level-mode":"none"}}),
        );
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 127, 255]))
            .save(dir.join("source.png"))
            .unwrap();
    }
    let out = tool(root)
        .args([
            "--compile",
            "out",
            "--filter-for-device-model",
            "iPhone15,2",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 26);
    // A standalone mipmap has the default colors interpretation (sRGB).
    for (name, format, stride) in formats.into_iter().chain([("Standalone", 186, 32)]) {
        let (key, desc) = rows
            .iter()
            .find(|(_, v)| {
                le(v, 36) == 1007 && v[40..].split(|b| *b == 0).next() == Some(name.as_bytes())
            })
            .unwrap();
        assert_eq!(le(desc, 184 + le(desc, 168) + 8), format);
        let v = rows
            .iter()
            .find(|(k, v)| le(v, 36) == 1008 && k[..k.len() - 2] == key[..key.len() - 2])
            .unwrap()
            .1;
        let end = 184 + le(v, 168);
        assert_eq!(le(v, end - 4), stride);
        let pixels = &v[end + 16..];
        match format {
            10 | 30 | 70 | 71 => assert_eq!(pixels, [255u8, 0, 127, 255][..stride / 8].repeat(64)),
            25 | 65 | 115 => assert_eq!(
                &pixels[..4],
                if format == 25 {
                    &[0, 60, 0, 60]
                } else {
                    &[0, 60, 0, 0]
                }
            ),
            555 => assert_eq!(le(pixels, 0), 638 | (384 << 10) | (894 << 20)),
            186 | 204 => assert_eq!(pixels.len(), 64),
            194 | 212 => assert_eq!(pixels.len(), 16),
            _ => unreachable!(),
        }
    }
}

#[test]
fn cube_faces_and_generated_levels_follow_metal_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut entries = Vec::new();
    for (i, face) in ["x+", "x-", "y+", "y-", "z+", "z-"]
        .iter()
        .enumerate()
        .rev()
    {
        let folder = format!("Face{i}.mipmapset");
        entries.push(json!({"filename":folder,"cube-face":face,"idiom":"universal"}));
        let dir = set(
            root,
            &format!("A.xcassets/Sky.cubetextureset/{folder}"),
            json!({"levels":[{"filename":"base.png","mipmap-level":"base"}]}),
        );
        image::RgbaImage::from_pixel(8, 8, image::Rgba([i as u8 * 30, 2, 3, 255]))
            .save(dir.join("base.png"))
            .unwrap();
    }
    let path = "A.xcassets/Sky.cubetextureset";
    let cube = set(root, path, json!({"textures":entries}));
    for platform in ["iphoneos", "iphonesimulator"] {
        let out = Command::new(env!("CARGO_BIN_EXE_xactool"))
            .current_dir(root)
            .args(["--platform", platform, "--compile", platform, "A.xcassets"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let data = fs::read(root.join(platform).join("Assets.car")).unwrap();
        let rows = renditions(&data);
        assert_eq!(rows.len(), 15);
        let format = variables(&data)["KEYFORMAT"];
        let graphics = (0..le(format, 8))
            .find(|i| le(format, 12 + 4 * i) == 23)
            .unwrap()
            * 2;
        let mut astc = 0;
        for (key, v) in rows {
            if le(v, 36) == 1007 {
                let p = &v[184 + le(v, 168)..];
                assert_eq!(&p[..4], b"RTXT");
                assert_eq!(le(p, 20), 5 | (4 << 16));
                continue;
            }
            assert_eq!(le(v, 36), 1008);
            assert_eq!(le(v, 172), 6);
            let payload = &v[204 + le(v, 168)..];
            let side = le(v, 12);
            for i in 0..6 {
                let b = &payload[le(v, 176 + 4 * i)..le(v, 180 + 4 * i)];
                assert_eq!(&b[..4], b"MLEC");
                assert_eq!(b.len(), 16 + le(b, 12));
                if key[graphics] != 2 {
                    assert_eq!(b.len(), 16 + side * side * 4);
                    assert!(
                        b[16..]
                            .chunks_exact(4)
                            .all(|p| p == [i as u8 * 30, 2, 3, 255])
                    );
                } else {
                    astc += 1;
                    assert_eq!(le(b, 12), side.div_ceil(4).pow(2) * 16);
                    assert_eq!((le(b, 16) >> 17) & 255, i * 30);
                }
            }
        }
        assert_eq!(astc, 24);
    }
    let reject = |msg: &str| {
        let result = tool(root)
            .args(["--compile", "bad", "A.xcassets"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(msg),
            "{result:?}"
        );
        assert!(!root.join("bad/Assets.car").exists());
    };
    image::RgbaImage::new(8, 4)
        .save(cube.join("Face0.mipmapset/base.png"))
        .unwrap();
    reject("square");
    entries[0]["cube-face"] = json!("x+");
    set(root, path, json!({"textures":entries}));
    reject("Duplicate texture face");
    entries[0]["cube-face"] = json!("unknown");
    set(root, path, json!({"textures":entries}));
    reject("z-");
}

#[test]
fn metal_slots_link_matching_device_memory_and_gpu() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/T.textureset",
        json!({"textures":[
            {"filename":"Base.mipmapset"},
            {"filename":"Fast.mipmapset","graphics-feature-set":"metal2v2"},
            {"filename":"Pad.mipmapset","idiom":"ipad","memory":"2GB"}
        ]}),
    );
    for (name, side) in [("Base", 4), ("Fast", 8), ("Pad", 16)] {
        let folder = set(
            &dir,
            &format!("{name}.mipmapset"),
            json!({"properties":{"level-mode":"none"},"levels":[{"mipmap-level":"base","filename":"img.png"}]}),
        );
        image::RgbaImage::new(side, side)
            .save(folder.join("img.png"))
            .unwrap();
    }
    for (out, model, count) in [
        ("all", None, 12),
        ("ipad", Some("iPad13,18"), 2),
        ("phone", Some("iPhone15,2"), 2),
    ] {
        let mut cmd = tool(root);
        if let Some(model) = model {
            cmd.args(["--filter-for-device-model", model]);
        }
        let output = cmd.args(["--compile", out, "A.xcassets"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let bytes = fs::read(root.join(out).join("Assets.car")).unwrap();
        let rows = renditions(&bytes);
        assert_eq!(rows.len(), count);
        let format = variables(&bytes)["KEYFORMAT"];
        for (k, v) in rows {
            let attr = |id| {
                (0..le(format, 8))
                    .find(|i| le(format, 12 + 4 * i) == id)
                    .map_or(0, |i| {
                        u16::from_le_bytes(k[i * 2..i * 2 + 2].try_into().unwrap()) as usize
                    })
            };
            let side = match (attr(15), attr(22), attr(23)) {
                (2, 2, _) => 16,
                (0, 0, 2) => 8,
                (0, 0, 0 | 1) => 4,
                other => panic!("{other:?}"),
            };
            assert_eq!(le(v, 12), side);
            if out == "ipad" {
                assert_eq!(side, 16);
            }
            if out == "phone" {
                assert_eq!(side, 8);
            }
            if le(v, 36) == 1007 {
                let p = &v[184 + le(v, 168)..];
                let refs = &p[32..p.len() - 4];
                for id in [15, 22, 23] {
                    let token = refs
                        .chunks_exact(4)
                        .map(|p| le(p, 0))
                        .find(|n| n & 65535 == id)
                        .unwrap_or(0);
                    assert_eq!(token >> 16, attr(id));
                }
            }
        }
    }
}

#[test]
fn ar_group_names_dimensions_and_object_transform() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let group = set(
        root,
        "A.xcassets/Markers.arresourcegroup",
        json!({"resources":[{"filename":"Poster.arreferenceimage"},{"filename":"Cube.arobject"},{"filename":"Box.arobject"}]}),
    );
    let image = set(
        &group,
        "Poster.arreferenceimage",
        json!({"images":[{"filename":"p.png"}],"properties":{"width":25,"unit":"centimeters"}}),
    );
    image::RgbaImage::new(8, 4)
        .save(image.join("p.png"))
        .unwrap();
    let origin = json!({"rotation":[0,0,1,std::f32::consts::FRAC_PI_2],"translation":[1,2,3],"scale":[2,1,1]});
    let mut spec = origin.clone();
    spec["version"] = json!(1);
    spec["content"] = json!("map.cv3dmap");
    let dir = set(&group, "Cube.arobject", json!({"properties":spec}));
    fs::write(dir.join("map.cv3dmap"), b"map-A").unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(group.join("Box.arobject")).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("Info.plist", opts).unwrap();
    plist::to_writer_xml(
        &mut zip,
        &json!({"Version":1,"ReferenceOrigin":origin,"TrackingDataReference":"map.cv3dmap"}),
    )
    .unwrap();
    zip.start_file("map.cv3dmap", opts).unwrap();
    zip.write_all(b"map-B").unwrap();
    zip.finish().unwrap();
    for platform in ["iphoneos", "iphonesimulator"] {
        let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
            .current_dir(root)
            .args(["--platform", platform, "--compile", platform, "A.xcassets"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let data = fs::read(root.join(platform).join("Assets.car")).unwrap();
        let rows = renditions(&data);
        assert_eq!(rows.len(), 4);
        let format = variables(&data)["KEYFORMAT"];
        let part = (0..le(format, 8))
            .find(|i| le(format, 12 + 4 * i) == 2)
            .unwrap()
            * 2;
        let mut maps = Vec::new();
        for (key, v) in rows {
            let part = u16::from_le_bytes(key[part..part + 2].try_into().unwrap());
            let end = 184 + le(v, 168);
            let float = |i| f32::from_bits(le(v, i) as u32);
            match (part, le(v, 36)) {
                (206, 1013) => {
                    assert_eq!(le(v, 212), 1013);
                    assert_eq!(le(v, 220), 3);
                    let mut pos = 228;
                    for name in ["Markers/Box", "Markers/Cube", "Markers/Poster"] {
                        let n = le(v, pos);
                        assert_eq!(&v[pos + 4..pos + 4 + n], name.as_bytes());
                        pos += 4 + n;
                    }
                    assert_eq!(pos, end);
                }
                (181, 12) => {
                    assert_eq!(le(v, end - 20), 1015);
                    assert_eq!([float(end - 8), float(end - 4)], [0.25, 0.125]);
                    assert_eq!(&v[end..end + 4], b"MLEC");
                }
                (207, 1014) => {
                    assert_eq!(le(v, end - 76), 1017);
                    assert_eq!(float(end - 60), 2.);
                    assert_eq!(float(end - 48), -1.);
                    assert_eq!(
                        [
                            float(end - 16),
                            float(end - 12),
                            float(end - 8),
                            float(end - 4)
                        ],
                        [1., 2., 3., 1.]
                    );
                    assert_eq!(&v[end..end + 4], b"DWAR");
                    assert_eq!(le(v, end + 12), 1);
                    maps.push(&v[end + 16..]);
                }
                other => panic!("{other:?}"),
            }
        }
        maps.sort();
        assert_eq!(maps, [b"map-A", b"map-B"]);
    }
    for width in [0, -1] {
        set(
            &group,
            "Poster.arreferenceimage",
            json!({"images":[{"filename":"p.png"}],"properties":{"width":width}}),
        );
        let out = tool(root)
            .args(["--compile", "bad", "A.xcassets"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("physical width"));
        assert!(!root.join("bad/Assets.car").exists());
    }
}

#[test]
fn metal_texture_keys_mips_and_astc_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let texture = set(
        root,
        "A.xcassets/Ground.textureset",
        json!({"textures":[{"idiom":"universal","filename":"Map.mipmapset"}],"properties":{"interpretation":"data","origin":"top-left"}}),
    );
    let dir = set(
        &texture,
        "Map.mipmapset",
        json!({"levels":[{"filename":"raw.png","mipmap-level":"base"},{"filename":"small.png","mipmap-level":"mipmap-level-1"}]}),
    );
    image::RgbaImage::from_fn(32, 32, |x, y| image::Rgba([x as u8, y as u8, 42, 128]))
        .save(dir.join("raw.png"))
        .unwrap();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 20, 30, 40]))
        .save(dir.join("small.png"))
        .unwrap();
    let compile = |out: &str| {
        tool(root)
            .args(["--compile", out, "A.xcassets"])
            .output()
            .unwrap()
    };
    let out = compile("out");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&data);
    assert_eq!(rows.len(), 21);
    let vars = variables(&data);
    let format = vars["KEYFORMAT"];
    let key = |k: &[u8], id| {
        let i = (0..le(format, 8))
            .find(|i| le(format, 12 + 4 * i) == id)
            .unwrap();
        u16::from_le_bytes(k[i * 2..i * 2 + 2].try_into().unwrap())
    };
    for (k, csi) in &rows {
        assert_eq!(key(k, 1), 41);
        let class = key(k, 23);
        let p = &csi[184 + le(csi, 168)..];
        if le(csi, 36) == 1007 {
            assert_eq!(&p[..4], b"RTXT");
            assert_eq!(le(p, 8), if class == 2 { 204 } else { 70 });
            assert_eq!(le(p, 20), 1 + (6 << 16));
            let mut cursor = 24;
            for mip in 0..6 {
                let target = rows
                    .iter()
                    .find(|(k, c)| le(c, 36) == 1008 && key(k, 23) == class && key(k, 9) == mip)
                    .unwrap()
                    .0;
                let end = cursor + 8 + le(p, cursor);
                for pair in p[cursor + 8..end - 4].chunks_exact(4) {
                    assert_eq!(key(target, le(pair, 0) & 65535), (le(pair, 0) >> 16) as u16);
                }
                cursor = end;
            }
            assert_eq!(cursor, p.len());
            continue;
        }
        let level = key(k, 9);
        let side = 32 >> level;
        assert_eq!(le(csi, 36), 1008);
        assert_eq!([le(csi, 12), le(csi, 16)], [side, side]);
        assert_eq!(&p[..4], b"MLEC");
        let mut bytes = Vec::new();
        if level == 0 {
            assert_eq!(le(p, 8), 4);
            lzfse_rust::decode_bytes(&p[16..], &mut bytes).unwrap();
        } else {
            assert_eq!(le(p, 8), 0);
            bytes.extend_from_slice(&p[16..]);
        }
        if class == 2 {
            assert_eq!(bytes.len(), side.div_ceil(4).pow(2) * 16);
            for block in bytes.chunks_exact(16) {
                let bits = u128::from_le_bytes(block.try_into().unwrap());
                assert_eq!(bits & 0x1ffff, 0x42 | (12 << 13));
                if level > 0 {
                    for i in 0..8 {
                        assert_eq!((bits >> (17 + 8 * i)) as u8, [10, 20, 30, 40][i / 2]);
                    }
                }
            }
        } else if level == 0 {
            assert_eq!(bytes[..4], [0, 31, 42, 128]);
        } else {
            assert_eq!(bytes, [10, 20, 30, 40].repeat(side * side));
        }
    }
    let active = tool(root)
        .args([
            "--compile",
            "active",
            "--filter-for-device-model",
            "iPhone15,2",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        active.status.success(),
        "{}",
        String::from_utf8_lossy(&active.stderr)
    );
    let bytes = fs::read(root.join("active/Assets.car")).unwrap();
    let active = renditions(&bytes);
    assert_eq!(active.len(), 7);
    for (k, v) in active {
        assert_eq!(key(k, 23), 2);
        assert!(rows.contains(&(k, v)));
    }
    let legacy = |model: &str| {
        tool(root)
            .args([
                "--compile",
                "legacy",
                "--filter-for-device-model",
                model,
                "A.xcassets",
            ])
            .output()
            .unwrap()
    };
    let no_metal = legacy("iPhone5,1");
    assert!(!no_metal.status.success());
    assert!(String::from_utf8_lossy(&no_metal.stderr).contains("Metal-capable device"));
    assert!(legacy("iPhone6,1").status.success());
    let bytes = fs::read(root.join("legacy/Assets.car")).unwrap();
    let levels = renditions(&bytes);
    assert_eq!(levels.len(), 7);
    for (k, v) in levels {
        assert_eq!(key(k, 23), 1);
        assert!(rows.contains(&(k, v)));
    }
    image::RgbaImage::new(3, 3)
        .save(dir.join("small.png"))
        .unwrap();
    assert!(!compile("bad").status.success());
    assert!(!root.join("bad/Assets.car").exists());
}

#[test]
fn device_profiles_select_before_decode_and_keep_dynamic_variants() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Sample.imageset",
        json!({"images":[
            {"filename":"two.png","scale":"2x","memory":"3GB"},
            {"filename":"four.png","scale":"2x","memory":"4GB"},
            {"filename":"wide.png","scale":"2x","display-gamut":"display-P3"},
            {"filename":"three.png","scale":"3x","memory":"6GB"},
            {"filename":"metal.png","scale":"3x","memory":"6GB","graphics-feature-set":"metal5v1"},
            {"filename":"large.png","scale":"3x","memory":"8GB"},
            {"filename":"dark.png","scale":"1x","appearances":[{"appearance":"luminosity","value":"dark"}]},
            {"filename":"localized.png","scale":"2x","locale":"it"},
            {"filename":"compact.png","scale":"2x","width-class":"compact"}
        ]}),
    );
    for file in [
        "two",
        "four",
        "wide",
        "metal",
        "dark",
        "localized",
        "compact",
    ] {
        image::RgbaImage::new(1, 1)
            .save(dir.join(format!("{file}.png")))
            .unwrap();
    }
    let compile = |model: &str| {
        tool(root)
            .args([
                "--compile",
                "out",
                "--filter-for-device-model",
                model,
                "A.xcassets",
            ])
            .output()
            .unwrap()
    };
    for (model, expected) in [
        ("iPhone15,2-B", "metal.png"),
        ("iPad12,2", "four.png"),
        ("iPad13,18", "two.png"),
        ("iPad14,3", "wide.png"),
    ] {
        let out = compile(model);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let data = fs::read(root.join("out/Assets.car")).unwrap();
        let mut files = renditions(&data)
            .into_iter()
            .map(|(_, v)| {
                std::str::from_utf8(v[40..168].split(|b| *b == 0).next().unwrap()).unwrap()
            })
            .collect::<Vec<_>>();
        let mut want = vec![expected, "dark.png", "localized.png", "compact.png"];
        files.sort();
        want.sort();
        assert_eq!(files, want);
    }
    for file in ["three.png", "large.png"] {
        image::RgbaImage::new(1, 1).save(dir.join(file)).unwrap();
    }
    let unknown = compile("iPhone99,1");
    assert!(
        unknown.status.success(),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    assert_eq!(
        renditions(&fs::read(root.join("out/Assets.car")).unwrap()).len(),
        9
    );
}

#[test]
fn metal_requirements_follow_the_model_gpu_family() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Flag.imageset",
        json!({"images":[
            {"filename":"base.png"},
            {"filename":"old.png","graphics-feature-set":"metal1v2"},
            {"filename":"mid.png","graphics-feature-set":"metal3v2"},
            {"filename":"new.png","graphics-feature-set":"metal4v1"},
            {"filename":"latest.png","graphics-feature-set":"metal5v1"}
        ]}),
    );
    for file in ["base", "old", "mid", "new", "latest"] {
        image::RgbaImage::new(1, 1)
            .save(dir.join(format!("{file}.png")))
            .unwrap();
    }
    for (model, file) in [
        ("iPhone5,1", "base.png"),
        ("iPhone6,1", "old.png"),
        ("iPhone8,1", "mid.png"),
        ("iPhone10,6", "new.png"),
        ("iPad16,3-B", "latest.png"),
    ] {
        let out = tool(root)
            .args([
                "--compile",
                "out",
                "--filter-for-thinning-device-configuration",
                model,
                "A.xcassets",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = fs::read(root.join("out/Assets.car")).unwrap();
        let rows = renditions(&bytes);
        assert_eq!(rows.len(), 1);
        assert_eq!(&rows[0].1[40..40 + file.len()], file.as_bytes());
    }
}

#[test]
fn car_variants_have_distinct_keys_and_bitmap_masks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Flag.imageset",
        json!({"images":[
            {"filename":"a.png"},
            {"filename":"a.png","width-class":"regular","height-class":"compact","memory":"2GB","graphics-feature-set":"metal1v2"},
            {"filename":"a.png","width-class":"compact","height-class":"regular","memory":"4GB","graphics-feature-set":"metal3v2"},
            {"filename":"a.png","memory":"3GB","graphics-feature-set":"metal5v1"}
        ]}),
    );
    image::RgbaImage::new(1, 1).save(dir.join("a.png")).unwrap();
    assert!(
        tool(root)
            .args(["--compile", "out", "A.xcassets"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let vars = variables(&data);
    let format = vars["KEYFORMAT"];
    let rows = renditions(&data);
    assert_eq!(rows.len(), 4);
    let leaf = block(&data, be(vars["BITMAPKEYS"], 8));
    let descriptor = block(&data, be(leaf, 12));
    assert_eq!(le(descriptor, 12), le(format, 8));
    for (attr, expected) in [
        (20, [0, 0, 1, 2]),
        (21, [0, 0, 2, 1]),
        (22, [0, 4, 3, 2]),
        (23, [0, 6, 4, 1]),
    ] {
        let i = (0..le(format, 8))
            .find(|i| le(format, 12 + 4 * i) == attr)
            .unwrap();
        let values = rows
            .iter()
            .map(|(k, _)| u16::from_le_bytes(k[i * 2..i * 2 + 2].try_into().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(values, expected);
        assert_eq!(
            le(descriptor, 16 + 4 * i),
            expected
                .iter()
                .fold(0usize, |mask, value| mask | (1 << value))
        );
    }
}

#[test]
fn embedded_profiles_convert_before_premultiplication() {
    use image::{ExtendedColorType, ImageEncoder};
    use moxcms::ColorProfile;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Art.imageset",
        json!({"images":[
            {"filename":"red.png","display-gamut":"display-P3"},
            {"filename":"gray.tiff"}
        ]}),
    );
    let mut png =
        image::codecs::png::PngEncoder::new(fs::File::create(dir.join("red.png")).unwrap());
    png.set_icc_profile(ColorProfile::new_srgb().encode().unwrap())
        .unwrap();
    png.write_image(&[255, 0, 0, 128], 1, 1, ExtendedColorType::Rgba8)
        .unwrap();
    let mut tiff =
        image::codecs::tiff::TiffEncoder::new(fs::File::create(dir.join("gray.tiff")).unwrap());
    tiff.set_icc_profile(ColorProfile::new_gray_with_gamma(1.0).encode().unwrap())
        .unwrap();
    tiff.write_image(&[128], 1, 1, ExtendedColorType::L8)
        .unwrap();
    let out = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&data);
    assert_eq!(rows.len(), 2);
    for ((_, csi), expected) in rows
        .iter()
        .zip([[188u8, 188, 188, 255], [18, 26, 117, 128]])
    {
        let decoded = pixels(csi);
        assert_eq!(decoded[3], expected[3]);
        for i in 0..3 {
            assert!(decoded[i].abs_diff(expected[i]) <= 1, "{:?}", &decoded[..4]);
        }
    }
}

#[test]
fn opaque_space_streams_preserve_pixels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Flag.imageset",
        json!({"images":[{"filename":"a.png"}]}),
    );
    let compile = |mode: &str| {
        let out = tool(root)
            .args(["--optimization", mode, "--compile", "out", "A.xcassets"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::read(root.join("out/Assets.car")).unwrap()
    };
    let mut seed = 37u32;
    for (codec, width, height) in [(8, 131, 129), (10, 127, 129), (11, 301, 120)] {
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let value = (seed >> 24) as u8;
            image::Rgba(match codec {
                8 => [5, (value % 4) * 70, 91, 255],
                10 => [x as u8, (x * y % 17) as u8, (y % 17) as u8, 255],
                _ => [(x % 64) as u8 * 4, y as u8 * 2, (x % 32) as u8 * 4, 255],
            })
        });
        image.save(dir.join("a.png")).unwrap();
        let normal = compile("time");
        let small = compile("space");
        assert_eq!(small, compile("space"));
        let csi = renditions(&small)[0].1;
        let p = &csi[184 + le(csi, 168)..];
        assert_eq!(
            le(p, 8),
            codec,
            "{codec}: {} vs {}",
            small.len(),
            normal.len()
        );
        assert!(small.len() < normal.len());
        assert_eq!(le(p, 4), 2);
        assert_eq!(le(p, 12), p.len() - 16);
        let mut bytes = vec![];
        let offset = match codec {
            8 => 16,
            10 => {
                assert_eq!(&p[32..40], b"dmap\x03\x01\x0a\x04");
                44
            }
            _ => {
                assert_eq!(&p[32..40], b"dmp2\x02\x01\x0a\x04");
                48
            }
        };
        assert_eq!(le(p, offset - 4), p.len() - offset);
        lzfse_rust::decode_bytes(&p[offset..], &mut bytes).unwrap();
        let w = width as usize;
        let h = height as usize;
        let n = w * h;
        let mut decoded = vec![];
        match codec {
            8 => {
                assert_eq!(le(&bytes, 0), 0xcafef00d);
                assert_eq!(&bytes[8..10], &[4, 0]);
                for row in bytes[26..].chunks_exact(w.div_ceil(8) * 2) {
                    for x in 0..w {
                        let j = x / 8 * 2;
                        let word = u16::from_le_bytes([row[j], row[j + 1]]);
                        let k = 10 + 4 * usize::from((word >> (14 - 2 * (x % 8))) & 3);
                        decoded.extend(bytes[k..k + 4].iter().rev().copied());
                    }
                }
            }
            10 => decoded = bytes,
            _ => {
                assert_eq!(le(p, 40), w + (h << 16));
                assert_eq!(bytes.len(), (7 * n + h).next_multiple_of(16));
                let mut samples = vec![[0i32; 3]; n];
                for i in 0..n {
                    let mut sample = match bytes[n + i / w] {
                        2 if i % w != 0 => samples[i - 1],
                        3 if i >= w => samples[i - w],
                        2 | 3 => [0; 3],
                        _ => panic!("invalid predictor"),
                    };
                    for (c, v) in sample.iter_mut().enumerate() {
                        let j = n + h + 3 * i + c;
                        let code = i32::from(bytes[j]) * 256 + i32::from(bytes[j + 3 * n]);
                        *v += if code % 2 == 0 { code / 2 } else { -(code / 2) };
                    }
                    samples[i] = sample;
                    let [y, co, cg] = sample;
                    decoded.extend([
                        (y - cg + co) as u8,
                        (y + cg) as u8,
                        (y - cg - co) as u8,
                        bytes[i],
                    ]);
                }
            }
        }
        let expected = image
            .pixels()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect::<Vec<_>>();
        assert_eq!(decoded.len(), expected.len());
        assert!(decoded == expected, "pixel mismatch for codec {codec}");
    }
}

#[test]
fn lossless_space_palette() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Test.imageset",
        json!({"images":[{"filename":"test.png","scale":"2x"}]}),
    );
    let mut seed = 17u32;
    let img = image::RgbaImage::from_fn(301, 201, |_, _| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        image::Rgba([(seed >> 28) as u8 * 16, 77, 192, 128])
    });
    img.save(dir.join("test.png")).unwrap();
    let run = |opt: &str| {
        let result = tool(root)
            .env("PATH", "")
            .args(["--optimization", opt, "--compile", "out", "A.xcassets"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::read(root.join("out/Assets.car")).unwrap()
    };
    let normal = run("time");
    let small = run("space");
    assert_eq!(small, run("space"));
    eprintln!("CAR bytes {} -> {}", normal.len(), small.len());
    assert!(small.len() < normal.len());
    let csi = renditions(&small)[0].1;
    let p = &csi[184 + le(csi, 168)..];
    assert_eq!(&p[..4], b"MLEC");
    assert_eq!(
        [
            le(p, 4),
            le(p, 8),
            le(p, 12),
            le(p, 16),
            le(p, 20),
            le(p, 24),
            le(p, 28)
        ],
        [0, 11, p.len() - 16, 1, 4, p.len() - 32, 0]
    );
    assert_eq!(&p[32..40], b"dmp2\x04\x01\x0a\x04");
    assert_eq!(le(p, 40), 301 + (201 << 16));
    assert_eq!(le(p, 44), 16 + (4 << 16));
    let end = 48 + 16 * 4;
    assert_eq!(le(p, end), p.len() - end - 4);
    let mut plane = Vec::new();
    lzfse_rust::decode_bytes(&p[end + 4..], &mut plane).unwrap();
    assert_eq!(plane.len(), 301 * 201);
    let original = pixels(renditions(&normal)[0].1);
    for (i, index) in plane.into_iter().enumerate() {
        assert!(index < 16);
        let at = 48 + index as usize * 4;
        let src = i / 301 * 1216 + i % 301 * 4;
        assert_eq!(&p[at..at + 4], &original[src..src + 4]);
        assert_eq!(&p[at..at + 4], &[96, 39, img.as_raw()[4 * i] / 2, 128]);
    }
    let varying = image::RgbaImage::from_fn(301, 201, |_, _| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        image::Rgba([((seed >> 20) as u8) & 15, 0, 0, (seed >> 24) as u8])
    });
    varying.save(dir.join("test.png")).unwrap();
    let normal = run("time");
    let split = run("space");
    eprintln!("CAR alpha bytes {} -> {}", normal.len(), split.len());
    assert_eq!(split, run("space"));
    let csi = renditions(&split)[0].1;
    let p = &csi[184 + le(csi, 168)..];
    assert_eq!(le(p, 44), 16 + (3 << 16));
    let mut planes = vec![];
    lzfse_rust::decode_bytes(&p[116..], &mut planes).unwrap();
    assert_eq!(planes.len(), 301 * 201 * 2);
    let (alpha, indices) = planes.split_at(301 * 201);
    for ((a, i), src) in alpha.iter().zip(indices).zip(varying.pixels()) {
        assert_eq!(*a, src[3]);
        let at = 48 + usize::from(*i) * 4;
        assert_eq!(
            &p[at..at + 4],
            &[
                0,
                0,
                ((u16::from(*a) * u16::from(src[0]) + 127) / 255) as u8,
                0
            ]
        );
    }
    image::RgbaImage::from_fn(301, 201, |x, y| image::Rgba([x as u8, y as u8, 0, 254]))
        .save(dir.join("test.png"))
        .unwrap();
    assert_eq!(run("time"), run("space"));
    let photo = image::RgbaImage::from_fn(301, 200, |x, y| image::Rgba([x as u8, y as u8, 0, 254]));
    photo.save(dir.join("test.png")).unwrap();
    let normal = run("time");
    let tight = run("space");
    eprintln!("CAR lossless bytes {} -> {}", normal.len(), tight.len());
    assert!(tight.len() < normal.len());
    assert_eq!(tight, run("space"));
    let csi = renditions(&tight)[0].1;
    let p = &csi[184 + le(csi, 168)..];
    assert_eq!(p[36], 3);
    assert_eq!(le(p, 44), p.len() - 48);
    let mut decoded = vec![];
    lzfse_rust::decode_bytes(&p[48..], &mut decoded).unwrap();
    let reference = pixels(renditions(&normal)[0].1);
    assert_eq!(decoded.len(), 301 * 200 * 4);
    for (row, expected) in decoded
        .as_chunks::<1204>()
        .0
        .iter()
        .zip(reference.as_chunks::<1216>().0)
    {
        assert_eq!(row, &expected[..1204]);
    }
}

#[test]
fn shared_sheet_links_preserve_pixels_dark_keys_and_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, rgba) in [("A", [201u8, 100, 10, 128]), ("B", [10, 100, 201, 128])] {
        let dir = set(
            root,
            &format!("A.xcassets/{name}.imageset"),
            json!({"images":[{"filename":"p.png","appearances":[{"appearance":"luminosity","value":"dark"}],"scale":"2x"}]}),
        );
        image::RgbaImage::from_pixel(3, 2, image::Rgba(rgba))
            .save(dir.join("p.png"))
            .unwrap();
    }
    let mut previous = None;
    for incremental in ["NO", "YES", "YES"] {
        let result = tool(root)
            .args([
                "--target-device",
                "iphone",
                "--target-device",
                "ipad",
                "--enable-incremental-distill",
                incremental,
                "--compile",
                "out",
                "A.xcassets",
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let bytes = fs::read(root.join("out/Assets.car")).unwrap();
        let rows = renditions(&bytes);
        assert_eq!(rows.len(), 3);
        let page = rows.iter().find(|(_, v)| le(v, 36) == 1004).unwrap().1;
        let decoded = pixels(page);
        let stride = (le(page, 12) * 4).next_multiple_of(32);
        let mut colors = Vec::new();
        for (_, v) in rows.iter().filter(|(_, v)| le(v, 36) == 1003) {
            let at = v.windows(4).position(|s| s == b"KLNI").unwrap();
            let (x, y) = (le(v, at + 8), le(v, at + 12));
            assert_eq!(
                &v[at + 30..at + 50],
                &[
                    1, 0, 9, 0, 2, 0, 181, 0, 12, 0, 2, 0, 7, 0, 1, 0, 0, 0, 0, 0
                ]
            );
            let offset = (le(page, 16) - y - 2) * stride + 4 * x;
            assert_eq!(decoded[offset - 4..offset], decoded[offset..offset + 4]);
            colors.push(decoded[offset..offset + 4].to_vec());
        }
        colors.sort();
        assert_eq!(colors, [vec![5, 50, 101, 128], vec![101, 50, 5, 128]]);
        if let Some(old) = previous {
            assert_eq!(bytes, old);
        }
        previous = Some(bytes);
    }
}

#[test]
fn device_icons_round_trip_cgbi_and_skip_wrong_slots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Main.appiconset",
        json!({"images":[
        {"filename":"a.png","scale":"2x","idiom":"iphone","size":"60x60"},
        {"filename":"a.png","scale":"3x","idiom":"iphone","size":"60x60"}]}),
    );
    let image =
        image::RgbaImage::from_fn(120, 120, |x, y| image::Rgba([x as u8, y as u8, 181, 255]));
    image.save(dir.join("a.png")).unwrap();
    let result = tool(root)
        .args([
            "--app-icon",
            "Main",
            "--compress-pngs",
            "--flattened-app-icon-path",
            "flat.png",
            "--compile",
            "out",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        image::open(root.join("flat.png")).unwrap().into_rgba8(),
        image
    );
    assert!(!root.join("out/Main60x60@3x.png").exists());
    let bytes = fs::read(root.join("out/Main60x60@2x.png")).unwrap();
    assert_eq!(&bytes[12..20], b"CgBI\x50\0\x20\x06");
    let index = bytes.windows(4).position(|w| w == b"iDOT").unwrap();
    let second = be(&bytes, index + 28);
    assert_eq!(&bytes[index + second..index + second + 4], b"IDAT");
    let dir = set(
        root,
        "B.xcassets/P.imageset",
        json!({"images":[{"filename":"p.png","scale":"1x"}]}),
    );
    fs::write(dir.join("p.png"), bytes).unwrap();
    let result = tool(root)
        .args(["--compile", "check", "B.xcassets"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(root.join("check/Assets.car")).unwrap();
    let raw = pixels(renditions(&bytes)[0].1);
    for (x, y, p) in image.enumerate_pixels() {
        let offset = (y * 120 + x) as usize * 4;
        assert_eq!(&raw[offset..offset + 4], &[p[2], p[1], p[0], 255]);
    }
}

#[test]
fn wide_color_and_float_texture_preserve_extended_samples() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = set(
        root,
        "A.xcassets/Red.imageset",
        json!({"properties":{"color-space":"display-p3"},"images":[{"filename":"p.png"}]}),
    );
    image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]))
        .save(dir.join("p.png"))
        .unwrap();
    let dir = set(
        root,
        "A.xcassets/Height.textureset",
        json!({"textures":[{"filename":"Mip.mipmapset","pixel-format":"r-16-float"}],"properties":{"interpretation":"data"}}),
    );
    let mip = set(
        &dir,
        "Mip.mipmapset",
        json!({"levels":[{"filename":"base.png","mipmap-level":"base"}],"properties":{"level-mode":"none"}}),
    );
    image::ImageBuffer::from_pixel(2, 2, image::Rgba([25701u16, 0, 0, 65535]))
        .save(mip.join("base.png"))
        .unwrap();
    let result = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    let wide = rows.iter().find(|(_, v)| &v[24..28] == b"WBGR").unwrap().1;
    let mut raw = Vec::new();
    lzfse_rust::decode_bytes(&wide[200 + le(wide, 168)..], &mut raw).unwrap();
    assert_eq!(raw.len(), 64);
    assert!(half::f16::from_le_bytes([raw[0], raw[1]]).to_f32() > 1.);
    assert!(half::f16::from_le_bytes([raw[2], raw[3]]).to_f32() < 0.);
    let level = rows.iter().find(|(_, v)| le(v, 36) == 1008).unwrap().1;
    let sample = half::f16::from_f32(25701. / 65535.).to_le_bytes();
    assert_eq!(&level[200 + le(level, 168)..], sample.repeat(4));
}

#[test]
fn tagged_sprite_variants_stay_inside_their_pack() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let atlas = set(
        root,
        "A.xcassets/Game.spriteatlas",
        json!({"properties":{"on-demand-resource-tags":["game"]}}),
    );
    let dir = set(
        &atlas,
        "Ship.imageset",
        json!({"images":[{"filename":"ship.png","scale":"1x"},{"filename":"ship.png","scale":"1x","appearances":[{"appearance":"luminosity","value":"dark"}]}]}),
    );
    image::RgbImage::from_pixel(4, 4, image::Rgb([41, 112, 151]))
        .save(dir.join("ship.png"))
        .unwrap();
    let result = tool(root)
        .args([
            "--bundle-identifier",
            "org.example.game",
            "--enable-on-demand-resources",
            "YES",
            "--compile",
            "out",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let packs = fs::read_dir(root.join("out/OnDemandResources"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(packs.len(), 1);
    let bytes = fs::read(packs[0].path().join("Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    for appearance in [0, 1] {
        for layout in [1003, 1004] {
            assert!(
                rows.iter()
                    .any(|(key, v)| key[0] == appearance && le(v, 36) == layout)
            );
        }
    }
}

#[test]
fn data_type_inference_and_system_color_components() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for file in ["document.JSON", "item.xyz", "notes"] {
        let path = set(
            root,
            &format!("A.xcassets/{file}.dataset"),
            json!({"data":[{"filename":file}]}),
        );
        fs::write(path.join(file), file).unwrap();
    }
    set(
        root,
        "A.xcassets/Blue.colorset",
        json!({"colors":[{"color":{"reference":"systemBlueColor","platform":"ios"}}]}),
    );
    set(
        root,
        "A.xcassets/Custom.colorset",
        json!({"colors":[{"color":{"components":{"red":"0x1FF","green":0.1,"blue":1}}}]}),
    );
    let out = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    for (file, uti) in [
        ("document.JSON", "public.json"),
        ("item.xyz", "dyn.age81u8p4"),
        ("notes", "dyn.age8u"),
    ] {
        let v = rows
            .iter()
            .find(|(_, v)| v.ends_with(file.as_bytes()))
            .unwrap()
            .1;
        assert_eq!(&v[40..60], b"CoreStructuredImage\0");
        assert_eq!(&v[216..216 + uti.len()], uti.as_bytes());
    }
    let blue = rows
        .iter()
        .find(|(_, v)| v.ends_with(b"systemBlueColor"))
        .unwrap()
        .1;
    assert_eq!(le(blue, 220), 0x101);
    assert_eq!(&blue[236..244], &f64::from(0.533f32).to_le_bytes());
    let custom = rows
        .iter()
        .find(|(_, v)| v[40..].starts_with(b"Custom\0"))
        .unwrap()
        .1;
    assert_eq!(&custom[228..236], &(511f64 / 4095.).to_le_bytes());
    assert_eq!(&custom[236..244], &f64::from(0.1f32).to_le_bytes());
}

#[test]
fn compression_policy_preserves_alpha_and_selects_smaller_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pixels = image::RgbaImage::from_fn(160, 160, |x, y| {
        let v = (y * 160 + x).wrapping_mul(2654435761).rotate_left(x % 23);
        image::Rgba([v as u8, (v >> 8) as u8, (v >> 16) as u8, 255])
    });
    let mut results = Vec::new();
    for policy in ["lossless", "lossy", "automatic"] {
        let dir = set(
            root,
            "A.xcassets/Photo.imageset",
            json!({"properties":{"compression-type":policy},"images":[{"filename":"p.png","scale":"1x"}]}),
        );
        pixels.save(dir.join("p.png")).unwrap();
        let out = tool(root)
            .args(["--compile", "out", "A.xcassets"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let bytes = fs::read(root.join("out/Assets.car")).unwrap();
        results.push(renditions(&bytes)[0].1.to_vec());
    }
    assert_eq!(&results[0][24..28], b"BGRA");
    assert_eq!(&results[1][24..28], b"GEPJ");
    assert!(results[1].len() < results[0].len());
    assert_eq!(results[2], results[1]);
    let dir = set(
        root,
        "A.xcassets/Photo.imageset",
        json!({"images":[{"filename":"p.png","compression-type":"lossy"}]}),
    );
    image::RgbaImage::from_fn(256, 1, |x, _| image::Rgba([127, 9, 38, x as u8]))
        .save(dir.join("p.png"))
        .unwrap();
    let out = tool(root)
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let data = common::pixels(renditions(&bytes)[0].1);
    assert!(
        data.chunks_exact(4)
            .enumerate()
            .all(|(i, p)| p[3] as usize == i)
    );
}
