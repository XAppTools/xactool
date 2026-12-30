//! Run with the selected Xcode on a macOS host.
#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn xcrun(root: &Path, arguments: &[&str]) -> Vec<u8> {
    let out = Command::new("xcrun")
        .current_dir(root)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{arguments:?}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn inspect(root: &Path, path: &str) -> Vec<Value> {
    let data = xcrun(root, &["assetutil", "--info", path]);
    serde_json::from_slice(&data).unwrap()
}

#[test]
fn apple_reads_icon_fields_and_matches_actool_bitmap_variants() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let catalog = root.join("App.xcassets");
    let icons = catalog.join("AppIcon.appiconset");
    let images = catalog.join("Badge.imageset");
    fs::create_dir_all(&icons).unwrap();
    fs::create_dir_all(&images).unwrap();
    let info = json!({"author":"xcode","version":1});
    fs::write(
        catalog.join("Contents.json"),
        json!({"info":info}).to_string(),
    )
    .unwrap();
    let mut entries = vec![];
    let mut badges = vec![];
    for scale in [2, 3] {
        let name = format!("icon@{scale}x.png");
        let pixels = image::RgbImage::from_fn(60 * scale, 60 * scale, |x, y| {
            image::Rgb([x as u8, y as u8, 120])
        });
        pixels.save(icons.join(&name)).unwrap();
        pixels.save(images.join(&name)).unwrap();
        entries.push(
            json!({"idiom":"iphone","size":"60x60","scale":format!("{scale}x"),"filename":name}),
        );
        badges.push(json!({"idiom":"iphone","scale":format!("{scale}x"),"filename":name}));
    }
    fs::write(
        icons.join("Contents.json"),
        json!({"info":info,"images":entries}).to_string(),
    )
    .unwrap();
    fs::write(
        images.join("Contents.json"),
        json!({"info":info,"images":badges}).to_string(),
    )
    .unwrap();
    let compiled = xactool::XCAssetCompiler::new("17.0")
        .compile(catalog)
        .unwrap();
    fs::write(
        root.join("Assets.car"),
        &compiled.files[Path::new("Assets.car")],
    )
    .unwrap();
    let ours = inspect(root, "Assets.car");
    assert_eq!(ours[0]["Platform"], "ios");
    assert_eq!(ours[0]["StorageVersion"], 17);
    assert_eq!(ours[0]["SchemaVersion"], 2);
    let icons: Vec<_> = ours
        .iter()
        .filter(|v| v["AssetType"] == "Icon Image")
        .collect();
    assert_eq!(icons.len(), 2);
    // Compare the shared image set independently of Xcode's app icon packaging.
    fs::create_dir(root.join("apple")).unwrap();
    xcrun(
        root,
        &[
            "actool",
            "--platform",
            "iphoneos",
            "--target-device",
            "iphone",
            "--minimum-deployment-target",
            "17.0",
            "--compile",
            "apple",
            "App.xcassets",
        ],
    );
    let apple = inspect(root, "apple/Assets.car");
    for scale in [2, 3] {
        let icon = icons.iter().find(|r| r["Scale"] == scale).unwrap();
        assert_eq!(icon["Idiom"], "phone");
        assert_eq!(icon["Name"], "AppIcon");
        assert_eq!(icon["RenditionName"], format!("icon@{scale}x.png"));
        assert_eq!(icon["PixelWidth"], 60 * scale);
        assert_eq!(icon["PixelHeight"], 60 * scale);
        assert_eq!(icon["Encoding"], "ARGB");
        assert_eq!(icon["BitsPerComponent"], 8);
        assert_eq!(icon["ColorModel"], "RGB");
        assert!(
            icon["Colorspace"]
                .as_str()
                .unwrap()
                .eq_ignore_ascii_case("srgb")
        );
        let badge = |v: &&Value| v["Name"] == "Badge" && v["Scale"] == scale;
        let actual = ours.iter().find(badge).unwrap();
        let expected = apple.iter().find(badge).unwrap();
        for field in [
            "AssetType",
            "Idiom",
            "PixelWidth",
            "PixelHeight",
            "BitsPerComponent",
            "ColorModel",
        ] {
            assert!(!expected[field].is_null(), "{field}");
            assert_eq!(actual[field], expected[field], "{field}");
        }
    }
}

#[test]
fn apple_compression_decodes_rust_frames() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut state = 1234u32;
    let noise: Vec<u8> = (0..16384)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect();
    let pixels = (0..4800u32)
        .flat_map(|i| [i as u8, (i / 60) as u8, 128, 255])
        .collect();
    let mut encoder = lzfse_rust::LzfseEncoder::default();
    for (i, input) in [vec![], vec![0; 65536], noise, pixels]
        .into_iter()
        .enumerate()
    {
        let mut frame = vec![];
        encoder.encode_bytes(&input, &mut frame).unwrap();
        fs::write(root.join(format!("{i}.raw")), input).unwrap();
        fs::write(root.join(format!("{i}.lzfse")), frame).unwrap();
    }
    fs::write(
        root.join("decode.swift"),
        include_str!("apple/decode.swift"),
    )
    .unwrap();
    xcrun(root, &["swift", "decode.swift"]);
}
