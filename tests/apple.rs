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
fn desktop_catalog_and_icon_round_trip_with_apple_tools() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let catalog = root.join("Desktop.xcassets");
    let images = catalog.join("Badge.imageset");
    let appiconset = catalog.join("AppIcon.appiconset");
    let icons = root.join("AppIcon.iconset");
    fs::create_dir_all(&images).unwrap();
    fs::create_dir(&appiconset).unwrap();
    fs::create_dir(&icons).unwrap();
    let info = json!({"author":"xcode","version":1});
    fs::write(
        catalog.join("Contents.json"),
        json!({"info":info}).to_string(),
    )
    .unwrap();
    let mut entries = vec![];
    for scale in [1, 2] {
        let filename = format!("badge@{scale}x.png");
        image::RgbImage::from_pixel(16 * scale, 16 * scale, image::Rgb([25, 50, 75]))
            .save(images.join(&filename))
            .unwrap();
        entries.push(json!({"idiom":"universal","filename":filename,"scale":format!("{scale}x")}));
    }
    fs::write(
        images.join("Contents.json"),
        json!({"info":info,"images":entries}).to_string(),
    )
    .unwrap();
    let mut names = vec![];
    let mut icon_entries = vec![];
    for size in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let suffix = if scale == 2 { "@2x" } else { "" };
            let filename = format!("icon_{size}x{size}{suffix}.png");
            image::RgbaImage::from_pixel(
                size * scale,
                size * scale,
                image::Rgba([25, 50, 75, 255]),
            )
            .save(icons.join(&filename))
            .unwrap();
            fs::copy(icons.join(&filename), appiconset.join(&filename)).unwrap();
            icon_entries.push(json!({"idiom":"mac","size":format!("{size}x{size}"),"scale":format!("{scale}x"),"filename":filename}));
            names.push(filename);
        }
    }
    fs::write(
        appiconset.join("Contents.json"),
        json!({"info":info,"images":icon_entries}).to_string(),
    )
    .unwrap();
    let report = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .args([
            "--platform",
            "macosx",
            "--minimum-deployment-target",
            "14.0",
            "--target-device",
            "mac",
            "--compile",
            "ours",
            "--app-icon",
            "AppIcon",
            "--output-partial-info-plist",
            "ours/partial.plist",
            "Desktop.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    fs::create_dir(root.join("apple")).unwrap();
    xcrun(
        root,
        &[
            "actool",
            "--platform",
            "macosx",
            "--minimum-deployment-target",
            "14.0",
            "--target-device",
            "mac",
            "--compile",
            "apple",
            "--app-icon",
            "AppIcon",
            "--output-partial-info-plist",
            "apple/partial.plist",
            "Desktop.xcassets",
        ],
    );
    let ours = inspect(root, "ours/Assets.car");
    let apple = inspect(root, "apple/Assets.car");
    let ours_info = plist::Value::from_file(root.join("ours/partial.plist")).unwrap();
    let apple_info = plist::Value::from_file(root.join("apple/partial.plist")).unwrap();
    for key in ["CFBundleIconFile", "CFBundleIconName"] {
        assert_eq!(
            ours_info.as_dictionary().unwrap()[key],
            apple_info.as_dictionary().unwrap()[key]
        );
    }
    for field in ["Platform", "PlatformVersion", "StorageVersion"] {
        assert_eq!(ours[0][field], apple[0][field], "{field}");
    }
    for (index, size) in [16, 32, 128, 256, 512].into_iter().enumerate() {
        for scale in [1, 2] {
            let matches = |v: &&Value| {
                v["Name"] == "AppIcon"
                    && v["AssetType"] == "Icon Image"
                    && v["Icon Index"] == index + 1
                    && v["Scale"] == scale
            };
            let actual = ours.iter().find(matches).unwrap();
            let expected = apple.iter().find(matches).unwrap();
            assert_eq!(actual["PixelWidth"], size * scale);
            for field in [
                "PixelWidth",
                "PixelHeight",
                "BitsPerComponent",
                "ColorModel",
            ] {
                assert_eq!(actual[field], expected[field], "{field}");
            }
        }
    }
    for scale in [1, 2] {
        let matches = |v: &&Value| v["Name"] == "Badge" && v["Scale"] == scale;
        let actual = ours.iter().find(matches).unwrap();
        let expected = apple.iter().find(matches).unwrap();
        for field in [
            "Name",
            "AssetType",
            "PixelWidth",
            "PixelHeight",
            "BitsPerComponent",
            "ColorModel",
        ] {
            assert_eq!(actual[field], expected[field], "{field}");
        }
    }
    let iconutil = |args: &[&str]| {
        let result = Command::new("iconutil")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    iconutil(&["-c", "icns", "AppIcon.iconset", "-o", "apple/AppIcon.icns"]);
    iconutil(&[
        "-c",
        "iconset",
        "apple/AppIcon.icns",
        "-o",
        "apple/Decoded.iconset",
    ]);
    iconutil(&[
        "-c",
        "iconset",
        "ours/AppIcon.icns",
        "-o",
        "ours/Decoded.iconset",
    ]);
    for filename in names {
        let expected = image::open(root.join("apple/Decoded.iconset").join(&filename))
            .unwrap()
            .to_rgba8();
        let actual = image::open(root.join("ours/Decoded.iconset").join(&filename))
            .unwrap()
            .to_rgba8();
        assert_eq!(actual, expected);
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
