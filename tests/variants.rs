mod common;
use common::*;
use serde_json::json;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .env("PATH", "")
        .args(args)
        .output()
        .unwrap()
}
fn success(result: Output) -> Vec<u8> {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn app_icon_appearances_are_distinct_even_if_base_comes_last() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let set = root.join("A.xcassets/Main.appiconset");
    fs::create_dir_all(&set).unwrap();
    let mut entries = vec![];
    for (mode, red) in [("tinted", 70), ("dark", 20), ("any", 245)] {
        let file = format!("{mode}.png");
        image::RgbImage::from_pixel(120, 120, image::Rgb([red, red, red]))
            .save(set.join(&file))
            .unwrap();
        entries.push(json!({"idiom":"iphone","size":"60x60","scale":"2x","filename":file,"appearances":[{"appearance":"luminosity","value":mode}]}));
    }
    fs::write(
        set.join("Contents.json"),
        json!({"images":entries}).to_string(),
    )
    .unwrap();
    success(run(
        root,
        &["--compile", "out", "--app-icon", "Main", "A.xcassets"],
    ));
    assert_eq!(
        image::open(root.join("out/Main60x60@2x.png"))
            .unwrap()
            .into_rgb8()[(0, 0)]
            .0,
        [245; 3]
    );
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 4);
    let list = rows.iter().find(|(_, v)| le(v, 36) == 1010).unwrap().1;
    let payload = &list[184 + le(list, 168)..];
    assert_eq!(&payload[..4], b"SISM");
    assert_eq!(
        (
            le(payload, 8),
            le(payload, 12),
            le(payload, 16),
            le(payload, 20)
        ),
        (1, 60, 60, 1)
    );
    for ((key, csi), (appearance, gray)) in
        rows.into_iter()
            .filter(|(_, v)| le(v, 36) == 12)
            .zip([(0, 245), (1, 20), (10, 70)])
    {
        assert_eq!(key[0], appearance);
        assert_eq!(&csi[24..28], b" 8AG");
        let raw = pixels(csi);
        assert_eq!(raw.len(), 120 * 256);
        for row in raw.chunks_exact(256) {
            assert_eq!(&row[..240], &[gray, 255].repeat(120));
            assert_eq!(&row[240..], &[0; 16]);
        }
    }
    for key in ["ISAppearanceTintable", "UIAppearanceDark"] {
        assert!(car.windows(key.len()).any(|w| w == key.as_bytes()));
    }
}

#[test]
fn composer_applies_overrides_blend_shadow_and_gradient_before_resizing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let set = root.join("Art.icon");
    fs::create_dir_all(set.join("Assets")).unwrap();
    fs::write(set.join("Assets/square.svg"),r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300"><rect width="300" height="300" fill="cyan"/></svg>"#).unwrap();
    let spec = json!({
        "fill":{"linear-gradient":["srgb:1,0,0,1","srgb:0,0,1,1"],"orientation":{"start":{"x":0,"y":0},"stop":{"x":1,"y":0}}},
        "fill-specializations":[{"appearance":"dark","value":{"solid":"srgb:1,1,1,1"}}],
        "groups":[{"shadow":{"kind":"neutral","opacity":1},"blend-mode":"multiply","blend-mode-specializations":[{"appearance":"dark","value":"plus-darker"}],
        "layers":[{"image-name":"square.svg","fill-specializations":[{"appearance":"dark","value":{"solid":"srgb:0,1,0,1"}}]}]}]
    });
    fs::write(set.join("icon.json"), spec.to_string()).unwrap();
    success(run(
        root,
        &[
            "--compile",
            "out",
            "--target-device",
            "iphone",
            "--app-icon",
            "Art",
            "Art.icon",
        ],
    ));
    let car = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&car);
    let part = |key: &[u8]| key[key.len() - 2];
    assert_eq!(rows.iter().filter(|(k, _)| part(k) == 220).count(), 18);
    let stacks: Vec<_> = rows.iter().filter(|(k, _)| part(k) == 245).collect();
    assert_eq!(stacks.len(), 2);
    for (key, v) in stacks {
        assert_eq!(le(v, 36), 1019);
        assert_eq!(le(v, 12), 1024);
        assert_eq!(le(v, 184), 1012);
        assert_eq!(le(v, 192), 2);
        assert_eq!(le(v, 200 + 48 + 20), if key[0] == 4 { 1 } else { 26 });
        for at in [200, 248] {
            let target = &v[at + 32..at + 44];
            assert!(rows.iter().any(
                |(k, _)| k[k.len() - 6..k.len() - 4] == target[10..12] && part(k) == target[6]
            ));
        }
        let effects = v
            .windows(4)
            .position(|w| w == 1021u32.to_le_bytes())
            .unwrap();
        assert_eq!(le(v, effects + 16 + 20 + 8), 3);
    }
    for (key, csi) in rows {
        if part(key) != 220 || le(csi, 12) != 1024 {
            continue;
        }
        let data = pixels(csi);
        let at = |x: usize, y: usize| &data[4 * (y * 1024 + x)..4 * (y * 1024 + x + 1)];
        if key[0] == 0 {
            assert_eq!(at(0, 0), [0, 0, 255, 255]);
            assert_eq!(at(1023, 0), [255, 0, 0, 255]);
            assert_eq!(at(512, 512)[2], 0);
        } else {
            assert_eq!(key[0], 1);
            assert_eq!(at(0, 0), [255; 4]);
            assert!(at(512, 670)[0] < 150);
            assert_eq!(at(512, 512), [0, 255, 0, 255]);
        }
    }
}

#[test]
fn tag_combinations_are_sorted_and_unique_without_reading_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, tags) in [
        ("One", vec!["b", "a"]),
        ("Two", vec!["a", "b"]),
        ("Three", vec!["c"]),
    ] {
        let set = root.join("A.xcassets").join(format!("{name}.dataset"));
        fs::create_dir_all(&set).unwrap();
        fs::write(
            set.join("Contents.json"),
            json!({"properties":{"on-demand-resource-tags":tags},"data":[{"filename":"missing"}]})
                .to_string(),
        )
        .unwrap();
    }
    let bytes = success(run(root, &["--print-asset-tag-combinations", "A.xcassets"]));
    let info: std::collections::BTreeMap<String, Vec<Vec<String>>> =
        plist::from_bytes(&bytes).unwrap();
    assert_eq!(
        info["com.apple.actool.asset-tag-combinations"],
        [vec!["a", "b"], vec!["c"]]
    );
}

#[test]
fn active_model_and_os_filter_launch_slots_before_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let set = root.join("A.xcassets/Splash.launchimage");
    fs::create_dir_all(&set).unwrap();
    fs::write(
        set.join("Contents.json"),
        json!({"images":[
            {"filename":"ipad.png","idiom":"ipad","minimum-system-version":"16.9"},
            {"filename":"phone.png","idiom":"iphone","minimum-system-version":"16.10.0"},
            {"filename":"missing.png","idiom":"iphone","minimum-system-version":"16.10.1"}
        ]})
        .to_string(),
    )
    .unwrap();
    for file in ["ipad.png", "phone.png"] {
        image::RgbImage::new(320, 480).save(set.join(file)).unwrap();
    }
    for (out, device) in [("pad", "iPad14,3"), ("phone", "iPhone15,2-B")] {
        let mut args = vec![
            "--compile",
            out,
            "--launch-image",
            "Splash",
            "--output-partial-info-plist",
            "out.plist",
            "--filter-for-device-model",
            "iPad14,3",
            "--filter-for-device-os-version",
            "16.10",
            "A.xcassets",
        ];
        if out == "phone" {
            args.extend(["--filter-for-thinning-device-configuration", device]);
        }
        success(run(root, &args));
        let info: serde_json::Value = plist::from_file(root.join("out.plist")).unwrap();
        assert_eq!(info["UILaunchImages"].is_array(), out == "phone");
        assert_eq!(info["UILaunchImages~ipad"].is_array(), out == "pad");
    }
}

#[test]
fn launch_images_share_scaled_slots_and_reject_invalid_geometry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let set = root.join("A.xcassets/Splash.launchimage");
    fs::create_dir_all(&set).unwrap();
    let args = [
        "--compile",
        "out",
        "--launch-image",
        "Splash",
        "--output-partial-info-plist",
        "out.plist",
        "A.xcassets",
    ];
    let mut images = vec![];
    for scale in [1, 2] {
        let file = format!("screen{scale}.png");
        image::RgbImage::new(1024 * scale, 768 * scale)
            .save(set.join(&file))
            .unwrap();
        images.push(json!({"filename":file,"scale":format!("{scale}x"),"orientation":"landscape","idiom":"ipad","minimum-system-version":"8.0"}));
    }
    fs::write(
        set.join("Contents.json"),
        json!({"images":images}).to_string(),
    )
    .unwrap();
    success(run(root, &args));
    let info: serde_json::Value = plist::from_file(root.join("out.plist")).unwrap();
    let group = info["UILaunchImages~ipad"].as_array().unwrap();
    assert_eq!(group.len(), 1);
    assert_eq!(group[0]["UILaunchImageSize"], "{768, 1024}");
    assert_eq!(group[0]["UILaunchImageOrientation"], "Landscape");
    let name = group[0]["UILaunchImageName"].as_str().unwrap();
    for suffix in ["", "@2x"] {
        assert!(root.join(format!("out/{name}{suffix}.png")).is_file());
    }
    image::RgbImage::new(5, 3)
        .save(set.join("screen2.png"))
        .unwrap();
    let error = run(root, &args);
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("Invalid scale"));
}

#[test]
fn atlas_pages_preserve_names_edges_alpha_and_scale() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, scale, w, color) in [
        ("A", 1, 4, [80, 90, 110, 255]),
        ("B", 1, 6, [10, 20, 30, 120]),
        ("C", 1, 1990, [1, 2, 3, 255]),
        ("A", 2, 8, [10, 10, 10, 255]),
    ] {
        let set = root
            .join("A.xcassets/Game.spriteatlas")
            .join(format!("{name}.imageset"));
        fs::create_dir_all(&set).unwrap();
        let file = format!("source{scale}.png");
        image::RgbaImage::from_pixel(w, 4, image::Rgba(color))
            .save(set.join(&file))
            .unwrap();
        let path = set.join("Contents.json");
        let mut entries = if path.exists() {
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap()
        } else {
            json!({"images":[]})
        };
        entries["images"]
            .as_array_mut()
            .unwrap()
            .push(json!({"filename":file,"scale":format!("{scale}x")}));
        fs::write(path, entries.to_string()).unwrap();
    }
    success(run(root, &["--compile", "out", "A.xcassets"]));
    let out = root.join("out/Game.atlasc");
    let info: serde_json::Value = plist::from_file(out.join("Game.plist")).unwrap();
    assert_eq!(info["format"], "APPL");
    let sheets = info["images"].as_array().unwrap();
    assert_eq!(sheets.len(), 3);
    let sprites = &sheets[0]["subimages"];
    assert_eq!(sprites[0]["name"], "A.png");
    assert_eq!(sprites[1]["textureRect"], "{{7, 1}, {6, 4}}");
    assert_eq!(sprites[1]["isFullyOpaque"], false);
    assert_eq!(sheets[1]["subimages"][0]["name"], "C.png");
    assert_eq!(sheets[2]["subimages"][0]["name"], "A@2x.png");
    let sheet = image::open(out.join(sheets[0]["path"].as_str().unwrap()))
        .unwrap()
        .into_rgba8();
    assert_eq!(sheet.dimensions(), (14, 6));
    assert_eq!(sheet[(5, 0)].0, [80, 90, 110, 255]);
    assert_eq!(sheet[(6, 0)].0, [10, 20, 30, 120]);
    assert_eq!(sheet[(12, 4)].0, [10, 20, 30, 120]);
    let args = [
        "--optimization",
        "space",
        "--compile",
        "compact",
        "A.xcassets",
    ];
    success(run(root, &args));
    let car = fs::read(root.join("compact/Assets.car")).unwrap();
    let rows = renditions(&car);
    assert_eq!(rows.len(), 8);
    let list = rows.iter().find(|(_, v)| le(v, 36) == 1005).unwrap().1;
    assert_eq!(le(list, 212), 1013);
    assert_eq!(le(list, 220), 3);
    assert_eq!(&list[228..], b"\x01\0\0\0A\x01\0\0\0B\x01\0\0\0C");
    let mut links = 0;
    for (_, v) in &rows {
        if le(v, 36) != 1003 {
            continue;
        }
        links += 1;
        assert_eq!(&v[256..260], b"KLNI");
        let pairs = &v[286..286 + le(v, 282)];
        let attrs = variables(&car)["KEYFORMAT"];
        let page = rows
            .iter()
            .find(|(k, data)| {
                le(data, 36) == 1004
                    && k.chunks_exact(2).enumerate().all(|(i, value)| {
                        let attr = le(attrs, 12 + i * 4);
                        let expected = pairs
                            .chunks_exact(4)
                            .find(|p| p[..2] == (attr as u16).to_le_bytes())
                            .map_or(&[0, 0][..], |p| &p[2..]);
                        value == expected
                    })
            })
            .unwrap()
            .1;
        assert!(le(v, 264) + le(v, 272) < le(page, 12));
        assert!(le(v, 268) + le(v, 276) < le(page, 16));
        if le(v, 272) == 6 {
            assert_eq!(le(v, 264), 7);
            assert_eq!(&pixels(page)[..4], &[110, 90, 80, 255]);
        }
    }
    assert_eq!(links, 4);
    fs::create_dir_all(root.join("A.xcassets/A.imageset")).unwrap();
    fs::write(
        root.join("A.xcassets/A.imageset/Contents.json"),
        r#"{"images":[{"filename":"a.png","scale":"1x"}]}"#,
    )
    .unwrap();
    sheet
        .save(root.join("A.xcassets/A.imageset/a.png"))
        .unwrap();
    assert!(String::from_utf8_lossy(&run(root, &args).stderr).contains("Duplicate sprite name A"));
}

#[test]
fn atlas_wraps_full_rows_without_losing_extruded_edges() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, color) in [("A", 10), ("B", 30), ("C", 50)] {
        let d = root.join(format!("A.xcassets/Game.spriteatlas/{name}.imageset"));
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("Contents.json"),
            r#"{"images":[{"filename":"row.png","scale":"1x"}]}"#,
        )
        .unwrap();
        image::RgbaImage::from_pixel(1200, 2, image::Rgba([color, 0, 0, 255]))
            .save(d.join("row.png"))
            .unwrap();
    }
    success(run(root, &["--compile", "out", "A.xcassets"]));
    let out = root.join("out/Game.atlasc");
    let info: serde_json::Value = plist::from_file(out.join("Game.plist")).unwrap();
    let pages = info["images"].as_array().unwrap();
    assert_eq!(pages.len(), 1);
    let sheet = image::open(out.join(pages[0]["path"].as_str().unwrap()))
        .unwrap()
        .into_rgba8();
    assert_eq!(sheet.dimensions(), (1202, 12));
    for (i, sprite) in pages[0]["subimages"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            sprite["textureRect"],
            format!("{{{{1, {}}}, {{1200, 2}}}}", 1 + i * 4)
        );
    }
    for (_, y, p) in sheet.enumerate_pixels() {
        assert_eq!(p.0, [10 + 20 * (y / 4) as u8, 0, 0, 255]);
    }
}
