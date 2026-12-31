mod common;

use common::{be, block, le, pixels, renditions, variables};
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn tool(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xactool"));
    command.current_dir(root).args([
        "--platform",
        "macosx",
        "--minimum-deployment-target",
        "14.0",
        "--target-device",
        "mac",
        "--output-format",
        "human-readable-text",
        "--compile",
        "out",
        "--output-partial-info-plist",
        "partial.plist",
    ]);
    command
}

fn catalog(root: &Path, name: &str, data: serde_json::Value) -> std::path::PathBuf {
    let path = root.join("Assets.xcassets").join(name);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("Contents.json"), data.to_string()).unwrap();
    path
}

fn icon_pixels(kind: &[u8], data: &[u8], size: u32) -> image::RgbaImage {
    if kind != b"ic04" && kind != b"ic05" {
        return image::load_from_memory_with_format(data, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
    }
    assert_eq!(&data[..4], b"ARGB");
    let mut image = image::RgbaImage::new(size, size);
    let mut offset = 4;
    let pixels = (size * size) as usize;
    for channel in [3, 0, 1, 2] {
        let mut values = Vec::new();
        while values.len() < pixels {
            let control = data[offset] as usize;
            offset += 1;
            if control >= 128 {
                values.resize(values.len() + control - 125, data[offset]);
                offset += 1;
            } else {
                let count = control + 1;
                values.extend_from_slice(&data[offset..offset + count]);
                offset += count;
            }
        }
        assert_eq!(values.len(), pixels);
        for (pixel, value) in image.pixels_mut().zip(values) {
            pixel[channel] = value;
        }
    }
    assert_eq!(offset, data.len());
    image
}

#[test]
fn desktop_iconset_and_appiconset_preserve_all_icon_representations() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let iconset = root.join("Icon.iconset");
    fs::create_dir(&iconset).unwrap();
    let slots = [
        (16, 1, b"ic04"),
        (16, 2, b"ic11"),
        (32, 1, b"ic05"),
        (32, 2, b"ic12"),
        (128, 1, b"ic07"),
        (128, 2, b"ic13"),
        (256, 1, b"ic08"),
        (256, 2, b"ic14"),
        (512, 1, b"ic09"),
        (512, 2, b"ic10"),
    ];
    let mut entries = Vec::new();
    let mut expected = Vec::new();
    for (index, (size, scale, _)) in slots.iter().enumerate() {
        let suffix = if *scale == 2 { "@2x" } else { "" };
        let filename = format!("icon_{size}x{size}{suffix}.png");
        let raster = image::RgbaImage::from_fn(size * scale, size * scale, |x, y| {
            let i = y * size * scale + x;
            // Exercise full literal packets, short runs and runs longer than 130 bytes.
            if *scale == 1 && *size <= 32 && i < 151 {
                image::Rgba([(i % 251) as u8, (i % 2) as u8 + 2, 3, (i % 97) as u8 + 127])
            } else {
                image::Rgba([index as u8, 2, 3, 127])
            }
        });
        raster.save(iconset.join(&filename)).unwrap();
        expected.push(raster);
        entries.push(json!({"filename": filename, "size": format!("{size}x{size}"), "scale": format!("{scale}x"), "idiom":"mac"}));
    }
    let appiconset = catalog(root, "AppIcon.appiconset", json!({"images": entries}));
    for entry in fs::read_dir(&iconset).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), appiconset.join(entry.file_name())).unwrap();
    }
    catalog(
        root,
        "PhoneIcon.appiconset",
        json!({"images":[{"filename":"missing.png","idiom":"iphone","size":"60x60","scale":"2x"}]}),
    );
    let report = tool(root)
        .args([
            "--app-icon",
            "AppIcon",
            "--include-all-app-icons",
            "Icon.iconset",
            "Assets.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let bytes = fs::read(root.join("out/AppIcon.icns")).unwrap();
    assert_eq!(bytes, fs::read(root.join("out/Icon.icns")).unwrap());
    assert_eq!(&bytes[..4], b"icns");
    assert_eq!(be(&bytes, 4), bytes.len());
    let mut offset = 8;
    for (index, &(size, scale, kind)) in slots.iter().enumerate() {
        assert_eq!(&bytes[offset..offset + 4], kind);
        let length = be(&bytes, offset + 4);
        let raster = icon_pixels(kind, &bytes[offset + 8..offset + length], size * scale);
        assert_eq!(raster.dimensions(), (size * scale, size * scale));
        assert_eq!(raster, expected[index]);
        offset += length;
    }
    assert_eq!(offset, bytes.len());
    let partial = plist::Value::from_file(root.join("partial.plist")).unwrap();
    let partial = partial.as_dictionary().unwrap();
    assert_eq!(partial["CFBundleIconFile"].as_string(), Some("AppIcon"));
    assert_eq!(partial["CFBundleIconName"].as_string(), Some("AppIcon"));
    assert!(!partial.contains_key("CFBundleIcons"));
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let vars = variables(&bytes);
    let format = vars["KEYFORMAT"];
    assert_eq!(
        (0..le(format, 8))
            .map(|i| le(format, 12 + 4 * i))
            .collect::<Vec<_>>(),
        [7, 13, 1, 2, 3, 17, 9, 11, 12]
    );
    assert_eq!(le(vars["CARHEADER"], 432), 1);
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 11);
    let (_, descriptor) = rows
        .iter()
        .find(|(_, value)| le(value, 36) == 1010)
        .unwrap();
    assert_eq!(&descriptor[212..216], b"SISM");
    assert_eq!(le(descriptor, 220), 5);
    for (index, size) in [16, 32, 128, 256, 512].into_iter().enumerate() {
        assert_eq!(le(descriptor, 224 + index * 12), size);
        assert_eq!(le(descriptor, 232 + index * 12), index + 1);
    }
}

#[test]
fn desktop_png_master_generates_missing_standard_slots() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let icon = catalog(
        root,
        "AppIcon.appiconset",
        json!({"images":[{"filename":"master.png","idiom":"universal","platform":"macos","size":"1024x1024"}]}),
    );
    image::RgbaImage::from_pixel(1024, 1024, image::Rgba([60, 80, 40, 255]))
        .save(icon.join("master.png"))
        .unwrap();
    let report = tool(root)
        .args(["--app-icon", "AppIcon", "Assets.xcassets"])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let bytes = fs::read(root.join("out/AppIcon.icns")).unwrap();
    let mut offset = 8;
    for size in [16, 32, 32, 64, 128, 256, 256, 512, 512, 1024] {
        let length = be(&bytes, offset + 4);
        let image = icon_pixels(
            &bytes[offset..offset + 4],
            &bytes[offset + 8..offset + length],
            size,
        );
        assert_eq!(image.dimensions(), (size, size));
        assert!(image.pixels().all(|pixel| pixel.0 == [60, 80, 40, 255]));
        offset += length;
    }
    assert_eq!(offset, bytes.len());
    let rows = renditions(&fs::read(root.join("out/Assets.car")).unwrap()).len();
    assert_eq!(rows, 11);
}

#[test]
fn desktop_composer_layers_and_fallback_sizes_follow_mac_reference() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let source = root.join("AppIcon.icon");
    fs::create_dir_all(source.join("Assets")).unwrap();
    image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 0, 0, 255]))
        .save(source.join("Assets/layer.png"))
        .unwrap();
    let spec = json!({
        "supported-platforms":{"squares":"shared"},
        "fill-specializations":[
            {"value":{"solid":"srgb:1,1,1,1"}},
            {"appearance":"dark","value":{"solid":"srgb:0,0,0,1"}},
            {"appearance":"tinted","value":{"solid":"srgb:0.5,0.5,0.5,1"}}
        ],
        "groups":[{"layers":[{"name":"Layer","image-name":"layer.png"}]}]
    });
    fs::write(source.join("icon.json"), spec.to_string()).unwrap();
    let report = tool(root)
        .args([
            "--app-icon",
            "AppIcon",
            "--flattened-app-icon-path",
            "preview.png",
            "AppIcon.icon",
        ])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    assert!(!root.join("preview.png").exists());
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    let stack_ids = rows
        .iter()
        .filter(|(_, r)| le(r, 36) == 1019)
        .map(|(key, _)| key[0])
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(stack_ids, [1, 8, 10].into_iter().collect());
    for (_, stack) in rows.iter().filter(|(_, r)| le(r, 36) == 1019) {
        let mut i = 184;
        while le(stack, i) != 1021 {
            i += 8 + le(stack, i + 4);
            assert!(i < 184 + le(stack, 168));
        }
        assert_eq!(le(stack, i + 8), 2);
        assert_eq!(le(stack, i + 44), 3);
        assert_eq!(le(stack, i + 48), 0.5f32.to_bits() as usize);
    }
    assert_eq!(rows.iter().filter(|(_, r)| le(r, 36) == 1020).count(), 3);
    let (_, descriptor) = rows
        .iter()
        .find(|(_, value)| le(value, 36) == 1010)
        .unwrap();
    assert_eq!(le(descriptor, 220), 7);
    for (index, size) in [16, 32, 64, 128, 256, 512, 1024].into_iter().enumerate() {
        assert_eq!(le(descriptor, 224 + index * 12), size);
        assert_eq!(le(descriptor, 232 + index * 12), index + 1);
    }
    // Both earlier macOS releases and current layered icon runtimes receive
    // application icons through the appropriate bundle metadata.
    let partial = plist::Value::from_file(root.join("partial.plist")).unwrap();
    let partial = partial.as_dictionary().unwrap();
    assert_eq!(partial["CFBundleIconName"].as_string(), Some("AppIcon"));
    assert_eq!(partial["CFBundleIconFile"].as_string(), Some("AppIcon"));
    let icns = fs::read(root.join("out/AppIcon.icns")).unwrap();
    let mut offset = 8;
    let mut checked = false;
    while offset < icns.len() {
        let length = be(&icns, offset + 4);
        if &icns[offset..offset + 4] == b"ic13" {
            let preview = icon_pixels(b"ic13", &icns[offset + 8..offset + length], 256);
            assert_eq!(preview.get_pixel(0, 0)[3], 0);
            assert_eq!(preview.get_pixel(128, 0)[3], 0);
            assert_eq!(preview.get_pixel(128, 30)[3], 255);
            assert_eq!(preview.get_pixel(128, 128)[3], 255);
            checked = true;
        }
        offset += length;
    }
    assert!(checked);
    let mut implicit = spec.clone();
    implicit["fill-specializations"] = json!([{"value":{"solid":"srgb:1,1,1,1"}}]);
    fs::write(source.join("icon.json"), implicit.to_string()).unwrap();
    let report = tool(root)
        .args(["--app-icon", "AppIcon", "AppIcon.icon"])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    let stack_ids = rows
        .iter()
        .filter(|(_, r)| le(r, 36) == 1019)
        .map(|(key, _)| key[0])
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(stack_ids, [1, 8, 10].into_iter().collect());
    assert_eq!(rows.iter().filter(|(_, r)| le(r, 36) == 1020).count(), 3);
    assert_eq!(rows.iter().filter(|(_, r)| le(r, 36) == 1021).count(), 1);
    let mut dark_stops = rows
        .iter()
        .filter(|(_, r)| le(r, 36) == 1009)
        .filter_map(|(_, r)| {
            let payload = &r[184 + le(r, 168)..];
            assert_eq!(&payload[..4], b"RLOC");
            (le(payload, 8) == 2).then(|| {
                assert_eq!(le(payload, 12), 2);
                f64::from_le_bytes(payload[16..24].try_into().unwrap())
            })
        })
        .collect::<Vec<_>>();
    dark_stops.sort_by(f64::total_cmp);
    assert_eq!(dark_stops, [f64::from(0.078f32), f64::from(0.192f32)]);
    let mut invalid = spec;
    invalid["supported-platforms"]["squares"] = json!(["iOS"]);
    fs::write(source.join("icon.json"), invalid.to_string()).unwrap();
    let report = tool(root)
        .args(["--app-icon", "AppIcon", "AppIcon.icon"])
        .output()
        .unwrap();
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stdout).contains("does not declare macOS"));
}

#[test]
fn desktop_catalog_filters_platform_and_retains_appearance_and_locale() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let image = catalog(
        root,
        "Badge.imageset",
        json!({"images":[
            {"filename":"missing-fallback.png","idiom":"universal","scale":"1x"},
            {"filename":"base.png","idiom":"mac","scale":"1x"},
            {"filename":"dark.png","idiom":"mac","scale":"2x","platform":"macos","locale":"fr","appearances":[{"appearance":"luminosity","value":"dark"}]},
            {"filename":"missing.png","idiom":"iphone","scale":"2x"},
            {"filename":"missing.png","idiom":"universal","scale":"3x"},
            {"filename":"missing.png","idiom":"universal","platform":"ios","scale":"1x"},
        ]}),
    );
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .save(image.join("base.png"))
        .unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
        .save(image.join("dark.png"))
        .unwrap();
    catalog(
        root,
        "Accent.colorset",
        json!({"colors":[{"idiom":"mac","color":{"reference":"windowBackgroundColor"},"appearances":[{"appearance":"contrast","value":"high"}]},{"idiom":"mac","color":{"color-space":"display-p3","components":{"red":"1.0","green":"0.5","blue":"0.0","alpha":"1.0"}},"appearances":[{"appearance":"luminosity","value":"light"}]},{"idiom":"mac","color":{"color-space":"srgb","components":{"red":"0.2","green":"0.3","blue":"0.4","alpha":"1.0"}},"appearances":[{"appearance":"luminosity","value":"light"},{"appearance":"contrast","value":"high"}]}]}),
    );
    let report = tool(root)
        .args([
            "--generate-swift-asset-symbols",
            "symbols.swift",
            "--generate-objc-asset-symbols",
            "symbols.h",
            "Assets.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let mut compiler = xactool::XCAssetCompiler::new("14.0");
    compiler.target_devices = vec!["mac".into()];
    let in_memory = compiler.compile(root.join("Assets.xcassets")).unwrap();
    assert_eq!(in_memory.files[Path::new("Assets.car")], bytes);
    let vars = variables(&bytes);
    let meta = vars["EXTENDED_METADATA"];
    assert_eq!(&meta[260..264], b"14.0");
    assert_eq!(&meta[516..522], b"macosx");
    assert!(vars.contains_key("LOCALIZATIONKEYS"));
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    let leaf = block(&bytes, be(vars["APPEARANCEKEYS"], 8));
    let names = (0..be(vars["APPEARANCEKEYS"], 16))
        .map(|index| std::str::from_utf8(block(&bytes, be(leaf, 16 + index * 8))).unwrap())
        .collect::<Vec<_>>();
    assert!(names.contains(&"NSAppearanceNameSystem"));
    assert!(names.contains(&"NSAppearanceNameDarkAqua"));
    assert!(names.contains(&"NSAppearanceNameAccessibilitySystem"));
    assert!(names.contains(&"NSAppearanceNameAqua"));
    assert!(names.contains(&"NSAppearanceNameAccessibilityAqua"));
    let format = vars["KEYFORMAT"];
    let attr = |id| {
        (0..le(format, 8))
            .find(|&index| le(format, 12 + 4 * index) == id)
            .unwrap()
            * 2
    };
    assert!(!(0..le(format, 8)).any(|index| le(format, 12 + 4 * index) == 15));
    let key_appearance = attr(7);
    let key_scale = attr(12);
    let key_locale = attr(13);
    assert!(rows.iter().any(|(key, _)| key[key_appearance] == 9));
    let (_, bitmap) = rows
        .iter()
        .find(|(key, row)| key[key_appearance] == 0 && le(row, 36) == 12)
        .unwrap();
    assert_eq!(&pixels(bitmap)[..4], &[0, 0, 255, 255]);
    assert!(
        rows.iter().any(|(key, _)| key[key_appearance] == 1
            && key[key_scale] == 2
            && key[key_locale] != 0)
    );
    let partial = plist::Value::from_file(root.join("partial.plist")).unwrap();
    assert_eq!(
        partial.as_dictionary().unwrap()["CFBundleLocalizations"]
            .as_array()
            .unwrap()[0]
            .as_string(),
        Some("fr")
    );
    assert!(
        fs::read_to_string(root.join("symbols.swift"))
            .unwrap()
            .contains("NSImage")
    );
    assert!(
        fs::read_to_string(root.join("symbols.h"))
            .unwrap()
            .contains("ACImageNameBadge")
    );
}

#[test]
fn desktop_vector_and_symbol_sets_use_desktop_variants() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let image = catalog(
        root,
        "Vector.imageset",
        json!({"images":[{"filename":"vector.svg","idiom":"mac"}]}),
    );
    fs::write(image.join("vector.svg"),r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="12"><rect width="10" height="12" fill="blue"/></svg>"#).unwrap();
    let symbol = catalog(
        root,
        "Mark.symbolset",
        json!({"symbols":[{"filename":"mark.svg"}]}),
    );
    let mut svg =
        String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300">"#);
    for size in ["S", "M", "L"] {
        svg.push_str(&format!(r#"<line id="Baseline-{size}" x1="0" x2="300" y1="100" y2="100"/><line id="Capline-{size}" x1="0" x2="300" y1="29.54" y2="29.54"/>"#));
    }
    svg.push_str(r#"<g id="Symbols"><g id="Regular-M"><path d="M0 0H100V100Z"/></g></g></svg>"#);
    fs::write(symbol.join("mark.svg"), svg).unwrap();
    let data = catalog(
        root,
        "Data.dataset",
        json!({"data":[{"filename":"data.txt","idiom":"mac"}]}),
    );
    fs::write(data.join("data.txt"), b"desktop data").unwrap();
    let report = tool(root)
        .args([
            "--generate-asset-symbol-index",
            "symbols.plist",
            "Assets.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    let bitmap_dimensions = rows
        .iter()
        .filter(|(_, row)| le(row, 12) != 0 && le(row, 16) != 0)
        .map(|(_, row)| (le(row, 12), le(row, 16)))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        bitmap_dimensions,
        [(10, 12), (20, 24)].into_iter().collect()
    );
    let glyph = rows
        .iter()
        .find(|(_, value)| le(value, 36) == 1017)
        .unwrap()
        .1;
    assert_eq!(le(glyph, 216), 40);
    assert_eq!(le(glyph, 256), 0);
    assert_eq!(le(glyph, 260), 1019);
    assert!(
        rows.iter()
            .any(|(_, value)| value.windows(12).any(|window| window == b"desktop data"))
    );
    let index = plist::Value::from_file(root.join("symbols.plist")).unwrap();
    let index = index.as_dictionary().unwrap();
    let symbols = index["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 1);
    assert_eq!(
        symbols[0].as_dictionary().unwrap()["relativePath"].as_string(),
        Some("./Mark.symbolset")
    );
    let images = index["images"].as_array().unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(
        images[0].as_dictionary().unwrap()["relativePath"].as_string(),
        Some("./Vector.imageset")
    );
}

#[test]
fn rejects_dimension_mismatch_without_publishing_outputs() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let iconset = root.join("Broken.iconset");
    fs::create_dir(&iconset).unwrap();
    image::RgbaImage::new(1, 1)
        .save(iconset.join("icon_16x16.png"))
        .unwrap();
    let report = tool(root).arg("Broken.iconset").output().unwrap();
    assert!(!report.status.success());
    assert!(String::from_utf8_lossy(&report.stdout).contains("16x16"));
    assert!(!root.join("out").exists());
}

#[test]
fn rejects_unknown_desktop_color_and_empty_texture_set() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let color = catalog(
        root,
        "Unknown.colorset",
        json!({"colors":[{"idiom":"mac","color":{"reference":"unknownSystemColor"}}]}),
    );
    let report = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(!report.status.success());
    assert!(
        String::from_utf8_lossy(&report.stdout)
            .contains("Unsupported system color unknownSystemColor")
    );
    assert!(!root.join("out").exists());
    fs::remove_dir_all(color).unwrap();
    catalog(root, "Texture.textureset", json!({"textures":[]}));
    let report = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(!report.status.success());
    assert!(
        String::from_utf8_lossy(&report.stdout).contains("Unsupported or missing macOS assets")
    );
    assert!(!root.join("out").exists());
}

#[test]
fn desktop_metal_textures_use_one_unqualified_track() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let texture = catalog(
        root,
        "Map.textureset",
        json!({
            "textures":[
                {"filename":"unused.mipmapset","idiom":"universal"},
                {"filename":"Map.mipmapset","idiom":"mac"},
                {"filename":"unused-memory.mipmapset","idiom":"mac","memory":"4GB"},
                {"filename":"unused-gpu.mipmapset","idiom":"mac","graphics-feature-set":"metal2v2"}
            ],"properties":{"interpretation":"data"}
        }),
    );
    let maps = texture.join("Map.mipmapset");
    fs::create_dir(&maps).unwrap();
    fs::write(
        maps.join("Contents.json"),
        json!({"levels":[
        {"filename":"base.png","mipmap-level":"base"},
        {"filename":"small.png","mipmap-level":"mipmap-level-1"}
    ],"properties":{"level-mode":"all"}})
        .to_string(),
    )
    .unwrap();
    image::RgbaImage::from_fn(8, 8, |x, y| image::Rgba([x as u8, y as u8, 17, 255]))
        .save(maps.join("base.png"))
        .unwrap();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([31, 29, 17, 255]))
        .save(maps.join("small.png"))
        .unwrap();
    let output = tool(root)
        .args(["--optimization", "time", "Assets.xcassets"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let vars = variables(&car);
    let format = vars["KEYFORMAT"];
    let attrs = (0..le(format, 8))
        .map(|i| le(format, 12 + 4 * i))
        .collect::<Vec<_>>();
    assert_eq!(attrs, [7, 13, 1, 2, 3, 17, 9, 11, 12]);
    let key = |k: &[u8], a| {
        u16::from_le_bytes(
            k[2 * attrs.iter().position(|&x| x == a).unwrap()..][..2]
                .try_into()
                .unwrap(),
        )
    };
    let rows = renditions(&car);
    assert_eq!(rows.len(), 5);
    let (descriptor_key, desc) = rows.iter().find(|(_, v)| le(v, 36) == 1007).unwrap();
    let data = &desc[184 + le(desc, 168)..];
    assert_eq!(&data[..4], b"RTXT");
    assert_eq!(le(data, 8), 70);
    assert_eq!(le(data, 20), 1 | (4 << 16));
    let mut offset = 24;
    for level in 0..4 {
        let (k, v) = rows
            .iter()
            .find(|(k, v)| le(v, 36) == 1008 && key(k, 9) == level)
            .unwrap();
        assert_eq!(key(k, 17), key(descriptor_key, 17));
        let end = offset + 8 + le(data, offset);
        for pair in data[offset + 8..end - 4].chunks_exact(4) {
            assert_eq!(usize::from(key(k, le(pair, 0) & 65535)), le(pair, 0) >> 16);
        }
        offset = end;
        let dim = 8 >> level;
        assert_eq!((le(v, 12), le(v, 16)), (dim, dim));
        let name = &v[40..40 + if level == 0 { 8 } else { 9 }];
        assert_eq!(
            name,
            if level == 0 {
                b"base.png".as_slice()
            } else {
                b"small.png".as_slice()
            }
        );
        let start = 184 + le(v, 168);
        assert_eq!(le(v, start - 4), 4 * dim);
        assert_eq!(&v[start..start + 4], b"MLEC");
        assert_eq!(
            &v[start + 16..start + 20],
            if level == 0 {
                &[0, 7, 17, 255]
            } else {
                &[31, 29, 17, 255]
            }
        );
    }
    assert_eq!(offset, data.len());
}

#[test]
fn desktop_explicit_texture_formats_and_standalone_mipmap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    catalog(
        root,
        "Unattached.mipmapset",
        json!({"levels":[{"filename":"ignored.png","mipmap-level":"base"}]}),
    );
    catalog(
        root,
        "Mobile.textureset",
        json!({"textures":[{"filename":"ignored.mipmapset","idiom":"mac","memory":"4GB","graphics-feature-set":"metal2v2"}]}),
    );
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("out/Assets.car").exists());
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
    for (name, _, _) in formats {
        let texture = catalog(
            root,
            &format!("{name}.textureset"),
            json!({"textures":[{"filename":"Map.mipmapset","pixel-format":name}],"properties":{"interpretation":"data"}}),
        );
        let mip = texture.join("Map.mipmapset");
        fs::create_dir(&mip).unwrap();
        fs::write(mip.join("Contents.json"),json!({"levels":[{"filename":"base.png","mipmap-level":"base"}],"properties":{"level-mode":"none"}}).to_string()).unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 127, 0, 255]))
            .save(mip.join("base.png"))
            .unwrap();
    }
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 24);
    for (name, format, stride) in formats {
        let (key, desc) = rows
            .iter()
            .find(|(_, v)| {
                le(v, 36) == 1007 && v[40..].split(|b| *b == 0).next() == Some(name.as_bytes())
            })
            .unwrap();
        assert_eq!(le(desc, 184 + le(desc, 168) + 8), format);
        let (_, v) = rows
            .iter()
            .find(|(k, v)| le(v, 36) == 1008 && k[10..12] == key[10..12])
            .unwrap();
        let start = 184 + le(v, 168);
        assert_eq!(le(v, start - 4), stride);
        if format == 30 {
            assert_eq!(&v[start + 16..], [255u8, 127].repeat(64));
        }
    }
}

#[test]
fn desktop_generated_mips_follow_apple_filter_and_supplied_level() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let texture = catalog(
        root,
        "Map.textureset",
        json!({
            "textures":[{"filename":"Map.mipmapset","idiom":"mac"}],
            "properties":{"interpretation":"data","origin":"top-left"}
        }),
    );
    let mip = texture.join("Map.mipmapset");
    fs::create_dir(&mip).unwrap();
    fs::write(
        mip.join("Contents.json"),
        json!({"levels":[
        {"filename":"base.png","mipmap-level":"base"},
        {"filename":"small.png","mipmap-level":"mipmap-level-1"}
    ],"properties":{"level-mode":"all"}})
        .to_string(),
    )
    .unwrap();
    for (name, size, seed) in [("base.png", 16, 0), ("small.png", 8, 7)] {
        image::RgbaImage::from_fn(size, size, |x, y| {
            image::Rgba([
                ((x * 17 + seed * 31) % 256) as u8,
                ((y * 23 + seed * 11) % 256) as u8,
                ((x * 7 + y * 5 + seed * 19) % 256) as u8,
                255,
            ])
        })
        .save(mip.join(name))
        .unwrap();
    }
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    // Samples from actual Apple actool on these original fixture inputs.
    // The later levels are each generated from the supplied 8x8 mip.
    for (width, expected) in [
        (
            4,
            b"\xF9\xE3\xA9\xFF\x84\xE3\xB7\xFF\x0D\xE3\xC5\xFF\x52\xE3\xD3\xFF".as_slice(),
        ),
        (2, b"\xAF\xCF\xAB\xFF\x2B\xCF\xC9\xFF".as_slice()),
        (1, b"\x75\x9E\xAF\xFF".as_slice()),
    ] {
        let (_, v) = rows
            .iter()
            .find(|(_, v)| le(v, 36) == 1008 && le(v, 12) == width)
            .unwrap();
        let start = 184 + le(v, 168);
        assert_eq!(&v[start + 16..start + 16 + expected.len()], expected);
    }
}

#[test]
fn desktop_color_texture_alpha_and_mips_use_linear_light() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, interpretation) in [
        ("Premultiplied", "colors"),
        ("Straight", "non-premultiplied-colors"),
    ] {
        let texture = catalog(
            root,
            &format!("{name}.textureset"),
            json!({"textures":[{"filename":"Map.mipmapset","idiom":"mac"}],"properties":{"interpretation":interpretation,"origin":"bottom-left"}}),
        );
        let mip = texture.join("Map.mipmapset");
        fs::create_dir(&mip).unwrap();
        fs::write(mip.join("Contents.json"),json!({"levels":[{"filename":"base.png","mipmap-level":"base"}],"properties":{"level-mode":"all"}}).to_string()).unwrap();
        image::RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([
                ((x * 37 + y * 17) % 256) as u8,
                ((x * 5 + y * 47) % 256) as u8,
                (255 * ((x / 3 + y / 2) % 2)) as u8,
                ((x * 21 + y * 13) % 256) as u8,
            ])
        })
        .save(mip.join("base.png"))
        .unwrap();
    }
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    // Samples measured in original Apple actool color fixtures. Remaining
    // ICC conversion and quantization differences are at most one byte here.
    let expected = [
        (
            "Premultiplied",
            [
                [0, 0, 0, 0, 5, 0, 0, 80],
                [25, 3, 0, 71, 25, 20, 97, 132],
                [65, 57, 88, 116, 116, 105, 138, 197],
                [105, 102, 134, 186, 89, 92, 135, 181],
                [106, 107, 138, 187, 0, 0, 0, 0],
            ],
        ),
        (
            "Straight",
            [
                [0, 0, 0, 0, 37, 4, 0, 80],
                [46, 26, 0, 71, 86, 41, 186, 132],
                [114, 116, 181, 116, 159, 124, 189, 197],
                [145, 136, 184, 186, 146, 141, 188, 181],
                [148, 150, 187, 187, 0, 0, 0, 0],
            ],
        ),
    ];
    let format = variables(&car)["KEYFORMAT"];
    let id = 2
        * (0..le(format, 8))
            .find(|&i| le(format, 12 + 4 * i) == 17)
            .unwrap();
    for (name, samples) in expected {
        let (descriptor_key, _) = rows
            .iter()
            .find(|(_, v)| {
                le(v, 36) == 1007 && v[40..].split(|b| *b == 0).next() == Some(name.as_bytes())
            })
            .unwrap();
        for (index, expected) in samples.into_iter().enumerate() {
            let width = 16 >> index;
            let (_, v) = rows
                .iter()
                .find(|(k, v)| {
                    le(v, 36) == 1008
                        && le(v, 12) == width
                        && k[id..id + 2] == descriptor_key[id..id + 2]
                })
                .unwrap();
            let start = 184 + le(v, 168) + 16;
            let count = if width == 1 { 4 } else { 8 };
            for (&actual, &expected) in v[start..start + count].iter().zip(&expected[..count]) {
                assert!(
                    actual.abs_diff(expected) <= 1,
                    "{name} level {index}: {actual} != {expected}"
                );
            }
        }
    }
}

#[test]
fn desktop_metal_quantization_follows_pixel_format() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, interpretation, format) in [
        ("LinearColor", "colors", "rgba-8-unorm"),
        ("SrgbData", "data", "rgba-8-unorm-sRGB"),
        ("R8Color", "colors", "r-8-unorm"),
    ] {
        let texture = catalog(
            root,
            &format!("{name}.textureset"),
            json!({"textures":[{"filename":"Map.mipmapset","idiom":"mac","pixel-format":format}],"properties":{"interpretation":interpretation,"origin":"bottom-left"}}),
        );
        let mip = texture.join("Map.mipmapset");
        fs::create_dir(&mip).unwrap();
        fs::write(mip.join("Contents.json"),json!({"levels":[{"filename":"base.png","mipmap-level":"base"}],"properties":{"level-mode":"all"}}).to_string()).unwrap();
        let size = if name == "R8Color" { 8 } else { 16 };
        image::RgbaImage::from_fn(size, size, |x, y| {
            image::Rgba([
                ((x * 37 + y * 17) % 256) as u8,
                ((x * 5 + y * 47) % 256) as u8,
                (255 * ((x / 3 + y / 2) % 2)) as u8,
                ((x * 21 + y * 13) % 256) as u8,
            ])
        })
        .save(mip.join("base.png"))
        .unwrap();
    }
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    let format = variables(&car)["KEYFORMAT"];
    let id = 2
        * (0..le(format, 8))
            .find(|&i| le(format, 12 + 4 * i) == 17)
            .unwrap();
    // Apple 26.6 and 27.1 produced these same raw samples.
    for (name, width, expected) in [
        (
            "LinearColor",
            16,
            b"\x00\x00\x00\x00\x00\x00\x00\x15\x03\x00\x00\x2A".as_slice(),
        ),
        (
            "SrgbData",
            8,
            b"\x1D\x17\x00\x10\x5C\x22\x7D\x3A".as_slice(),
        ),
        ("R8Color", 8, b"\x00\x00\x02\x0A\x18\x32\x5C\x00".as_slice()),
    ] {
        let (descriptor_key, _) = rows
            .iter()
            .find(|(_, v)| {
                le(v, 36) == 1007 && v[40..].split(|b| *b == 0).next() == Some(name.as_bytes())
            })
            .unwrap();
        let (_, v) = rows
            .iter()
            .find(|(k, v)| {
                le(v, 36) == 1008
                    && le(v, 12) == width
                    && k[id..id + 2] == descriptor_key[id..id + 2]
            })
            .unwrap();
        let start = 184 + le(v, 168) + 16;
        assert_eq!(&v[start..start + expected.len()], expected);
    }
}

#[test]
fn desktop_cube_texture_contains_all_faces_and_levels() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let faces = ["x+", "x-", "y+", "y-", "z+", "z-"];
    let cube = catalog(
        root,
        "Sky.cubetextureset",
        json!({"textures":faces.iter().enumerate().map(|(i,f)|json!({"filename":format!("Face{i}.mipmapset"),"idiom":"mac","cube-face":f})).collect::<Vec<_>>(),"properties":{"interpretation":"data"}}),
    );
    for (i, _) in faces.iter().enumerate() {
        let mip = cube.join(format!("Face{i}.mipmapset"));
        fs::create_dir(&mip).unwrap();
        fs::write(mip.join("Contents.json"),json!({"levels":[{"filename":"base.png","mipmap-level":"base"}],"properties":{"level-mode":"all"}}).to_string()).unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([u8::try_from(i).unwrap(), 5, 11, 255]))
            .save(mip.join("base.png"))
            .unwrap();
    }
    let output = tool(root).arg("Assets.xcassets").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    let desc = rows.iter().find(|(_, v)| le(v, 36) == 1007).unwrap().1;
    let start = 184 + le(desc, 168);
    assert_eq!(le(desc, start + 8), 70);
    assert_eq!(le(desc, start + 20), 5 | (4 << 16));
    for (_, v) in rows.iter().filter(|(_, v)| le(v, 36) == 1008) {
        let width = le(v, 12);
        assert_eq!(le(v, 172), 6);
        let start = 176 + 4 * 7 + le(v, 168);
        for i in 0..6 {
            let face = start + le(v, 176 + 4 * i);
            assert_eq!(&v[face..face + 4], b"MLEC");
            assert_eq!(le(v, face + 12), width * width * 4);
            assert_eq!(
                &v[face + 16..face + 20],
                &[u8::try_from(i).unwrap(), 5, 11, 255]
            );
        }
    }
}

#[test]
fn desktop_sprite_atlas_uses_namespaced_linked_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    catalog(
        root,
        "Game.spriteatlas",
        json!({"properties":{"provides-namespace":true}}),
    );
    for (name, width) in [("Alpha", 9), ("Beta", 7)] {
        let sprite = catalog(
            root,
            &format!("Game.spriteatlas/{name}.imageset"),
            json!({"images":[
                {"filename":"unused.png","idiom":"universal","scale":"1x"},
                {"filename":"base.png","idiom":"mac","scale":"1x"},
                {"filename":"light.png","idiom":"mac","scale":"1x","appearances":[{"appearance":"luminosity","value":"light"}]},
                {"filename":"retina.png","idiom":"mac","scale":"2x"}
            ]}),
        );
        for (file, w, h) in [
            ("base.png", width, 8),
            ("light.png", width, 8),
            ("retina.png", width * 2, 16),
        ] {
            image::RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([41, 89, 17, if x == 0 || y == 0 { 0 } else { 255 }])
            })
            .save(sprite.join(file))
            .unwrap();
        }
    }
    let output = tool(root)
        .args(["--optimization", "time", "Assets.xcassets"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("out/Game.atlasc").exists());
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 10);
    let contents = rows.iter().find(|(_, v)| le(v, 36) == 1005).unwrap().1;
    assert!(contents.windows(10).any(|s| s == b"Game/Alpha"));
    assert!(contents.windows(9).any(|s| s == b"Game/Beta"));
    let format = variables(&car)["KEYFORMAT"];
    let attrs = (0..le(format, 8))
        .map(|i| le(format, 12 + 4 * i))
        .collect::<Vec<_>>();
    assert_eq!(attrs, [7, 13, 1, 2, 3, 17, 11, 12]);
    let key = |k: &[u8], a| {
        let i = attrs.iter().position(|&x| x == a).unwrap();
        usize::from(u16::from_le_bytes(k[i * 2..i * 2 + 2].try_into().unwrap()))
    };
    for (k, v) in rows.iter().filter(|(_, v)| le(v, 36) == 1003) {
        let mut offset = 184;
        let stop = 184 + le(v, 168);
        while le(v, offset) != 1010 {
            offset += 8 + le(v, offset + 4);
            assert!(offset < stop);
        }
        let link = &v[offset + 8..offset + 8 + le(v, offset + 4)];
        assert_eq!(&link[..4], b"KLNI");
        let keys = &link[30..];
        let page = rows
            .iter()
            .find(|(candidate, c)| {
                le(c, 36) == 1004
                    && key(candidate, 7) == key(k, 7)
                    && key(candidate, 12) == key(k, 12)
            })
            .unwrap()
            .0;
        for pair in keys[..keys.len() - 4].chunks_exact(4) {
            assert_eq!(key(page, le(pair, 0) & 65535), le(pair, 0) >> 16);
        }
    }
    for (_, v) in rows.iter().filter(|(_, v)| le(v, 36) == 1004) {
        let mut offset = 184;
        let mut tags = vec![];
        while offset < 184 + le(v, 168) {
            tags.push(le(v, offset));
            offset += 8 + le(v, offset + 4);
        }
        assert_eq!(tags, [1001, 1012, 1020, 1021, 1004, 1006, 1007]);
        let dims = (le(v, 12), le(v, 16));
        assert!(dims == (20, 10) || dims == (36, 18), "{dims:?}");
    }
}
