use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn plist(output: &Output) -> Value {
    plist::from_bytes(&output.stdout).unwrap()
}

#[test]
fn swiftbuild_runtime_and_symbol_option_domains() {
    let dir = tempfile::tempdir().unwrap();
    for (flag, values) in [
        ("--generate-asset-symbol-errors", &["YES", "NO"][..]),
        (
            "--lightweight-asset-runtime-mode",
            &["default", "enabled", "disabled", "YES", "NO"][..],
        ),
    ] {
        for value in values {
            assert!(invoke(dir.path(), &[flag, value]).status.success());
        }
        let output = invoke(dir.path(), &[flag, "invalid"]);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(flag)
                || String::from_utf8_lossy(&output.stdout).contains(flag)
        );
    }
}

#[test]
fn runtime_selection_and_reference_object_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let catalog = root.join("A.xcassets");
    fs::create_dir(&catalog).unwrap();
    for mode in ["enabled", "disabled"] {
        let out = invoke(
            root,
            &[
                "--compile",
                mode,
                "--lightweight-asset-runtime-mode",
                mode,
                "A.xcassets",
            ],
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            plist(&out).get("com.apple.actool.notices").is_some(),
            mode == "disabled"
        );
    }
    let group = catalog.join("Markers.arresourcegroup");
    fs::create_dir(&group).unwrap();
    fs::write(
        group.join("Contents.json"),
        r#"{"resources":[{"filename":"Part.referenceobject"}]}"#,
    )
    .unwrap();
    let result = invoke(root, &["--compile", "out", "A.xcassets"]);
    assert!(!result.status.success());
    assert!(
        plist(&result)["com.apple.actool.errors"][0]["description"]
            .as_str()
            .unwrap()
            .contains("Copy Bundle Resources")
    );
    assert!(!root.join("out/Assets.car").exists());
}

#[test]
fn swiftbuild_options_and_queries_without_catalogs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let result = invoke(
        root,
        &[
            "--generate-asset-symbol-errors",
            "YES",
            "--include-language",
            "it",
            "--include-language",
            "en",
            "--ui-framework-family",
            "UIKit",
            "--sticker-pack-strings-file",
            "it.strings",
            "--sticker-pack-strings-file",
            "en.strings",
            "--enable-incremental-distill",
            "YES",
            "--filter-for-thinning-device-configuration",
            "iphone",
            "--filter-for-device-model",
            "iPhone15,2",
            "--filter-for-device-os-version",
            "17.0",
            "--include-partial-info-plist-localizations",
            "NO",
            "--lightweight-asset-runtime-mode",
            "NO",
            "--complication",
            "Clock",
            "--flattened-app-icon-path",
            "icon.png",
            "--leaderboard-identifier-prefix",
            "games",
            "--leaderboard-set-identifier-prefix",
            "sets",
            "--print-asset-tag-combinations",
        ],
    );
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(
        plist(&result)["com.apple.actool.asset-tag-combinations"],
        serde_json::json!([])
    );
    for args in [&[][..], &["Missing.xcassets"]] {
        let out = invoke(root, args);
        assert!(out.status.success());
        assert_eq!(plist(&out), serde_json::json!({}));
    }
    let help = invoke(root, &["--help"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--compile"));
}

#[test]
fn incremental_rasters_reuse_valid_records_and_repair_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let set = root.join("A.xcassets/Picture.imageset");
    fs::create_dir_all(&set).unwrap();
    fs::write(
        set.join("Contents.json"),
        r#"{"images":[{"filename":"a.png","scale":"1x"},{"filename":"a.tiff","scale":"2x"}]}"#,
    )
    .unwrap();
    for file in ["a.png", "a.tiff"] {
        image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]))
            .save(set.join(file))
            .unwrap();
    }
    let run = |dir: &str, mode: &str| {
        let out = invoke(
            root,
            &[
                "--compile",
                dir,
                "--enable-incremental-distill",
                mode,
                "A.xcassets",
            ],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::read(root.join(dir).join("Assets.car")).unwrap()
    };
    let original = run("clean", "NO");
    let cache = root.join(".xactool-cache");
    assert!(!cache.exists());
    assert_eq!(original, run("first", "YES"));
    let files = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 2);
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    for p in &files {
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }
    let backup = fs::read(&files[0]).unwrap();
    let mut broken = backup.clone();
    *broken.last_mut().unwrap() ^= 1;
    fs::write(&files[0], broken).unwrap();
    assert_eq!(original, run("second", "YES"));
    assert_eq!(backup, fs::read(&files[0]).unwrap());
    assert_eq!(files[1].metadata().unwrap().modified().unwrap(), stamp);
    image::RgbaImage::new(8, 8).save(set.join("a.png")).unwrap();
    let changed = run("third", "YES");
    assert_ne!(original, changed);
    assert_eq!(changed, run("clean", "NO"));
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 3);
    fs::write(
        set.join("Contents.json"),
        r#"{"images":[{"filename":"a.png","scale":"3x"},{"filename":"a.tiff","scale":"2x"}]}"#,
    )
    .unwrap();
    assert_eq!(run("fourth", "YES"), run("clean", "NO"));
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 4);
}

#[test]
fn incremental_writes_compare_content_and_restore_damaged_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let folder = root.join("A.xcassets/File.dataset");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("Contents.json"),
        r#"{"data":[{"filename":"value.bin"}]}"#,
    )
    .unwrap();
    fs::write(folder.join("value.bin"), vec![5u8; 35000]).unwrap();
    let run = || {
        let out = invoke(
            root,
            &[
                "--compile",
                "out",
                "--output-partial-info-plist",
                "out.plist",
                "--export-dependency-info",
                "deps",
                "--enable-incremental-distill",
                "YES",
                "A.xcassets",
            ],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        plist(&out)
    };
    let report = run();
    let paths = ["out/Assets.car", "out.plist", "deps"].map(|p| root.join(p));
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    for p in &paths {
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }
    assert_eq!(run(), report);
    for p in &paths {
        assert_eq!(p.metadata().unwrap().modified().unwrap(), stamp);
    }
    let bytes = fs::read(&paths[0]).unwrap();
    let mut damaged = bytes.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&paths[0], damaged).unwrap();
    assert_eq!(run(), report);
    assert_eq!(fs::read(&paths[0]).unwrap(), bytes);
    fs::write(folder.join("value.bin"), vec![6u8; 35000]).unwrap();
    assert_eq!(run(), report);
    assert_ne!(fs::read(&paths[0]).unwrap(), bytes);
    assert_eq!(paths[1].metadata().unwrap().modified().unwrap(), stamp);
}

#[test]
fn parse_errors_use_requested_format_and_exit_one() {
    let dir = tempfile::tempdir().unwrap();
    for format in ["xml1", "binary1", "human-readable-text"] {
        let out = invoke(dir.path(), &["--bogus-flag", "--output-format", format]);
        assert_eq!(out.status.code(), Some(1));
        if format == "human-readable-text" {
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(
                text.starts_with("/* com.apple.actool.errors */\nerror: ")
                    && text.contains("--bogus-flag")
            );
        } else {
            assert_eq!(out.stdout.starts_with(b"bplist00"), format == "binary1");
            assert!(
                plist(&out)["com.apple.actool.errors"][0]["description"]
                    .as_str()
                    .unwrap()
                    .contains("--bogus-flag")
            );
        }
    }
}

#[test]
fn failed_compile_exports_inputs_without_claiming_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("A.xcassets")).unwrap();
    let out = invoke(
        root,
        &[
            "--compile",
            "out",
            "--app-icon",
            "Missing",
            "--output-partial-info-plist",
            "out/icon.plist",
            "--export-dependency-info",
            "deps/info",
            "A.xcassets",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        plist(&out)["com.apple.actool.errors"][0]["description"]
            .as_str()
            .unwrap()
            .contains("Missing")
    );
    let deps = fs::read(root.join("deps/info")).unwrap();
    assert!(deps.starts_with(b"\0actool-25509\0\x10") && deps.ends_with(b"A.xcassets\0"));
    assert!(!root.join("out/Assets.car").exists());
}

#[test]
fn symbol_write_errors_preserve_other_outputs_and_default_to_modern_swift() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let set = root.join("A.xcassets/Badge.imageset");
    fs::create_dir_all(&set).unwrap();
    fs::write(
        set.join("Contents.json"),
        r#"{"images":[{"filename":"badge.png","idiom":"iphone"}]}"#,
    )
    .unwrap();
    fs::create_dir(root.join("blocked")).unwrap();
    let out = invoke(
        root,
        &[
            "--target-device",
            "watch",
            "--generate-swift-asset-symbols",
            "out.swift",
            "--generate-objc-asset-symbols",
            "blocked",
            "--generate-asset-symbol-index",
            "index.plist",
            "A.xcassets",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let report = plist(&out);
    assert!(
        report["com.apple.actool.errors"][0]["description"]
            .as_str()
            .unwrap()
            .contains("blocked")
    );
    let paths = report["com.apple.actool.compilation-results"]["output-files"]
        .as_array()
        .unwrap();
    assert_eq!(paths.len(), 2);
    assert!(paths[0].as_str().unwrap().ends_with("index.plist"));
    assert!(paths[1].as_str().unwrap().ends_with("out.swift"));
    let swift = fs::read_to_string(root.join("out.swift")).unwrap();
    assert!(
        swift.contains("static let badge")
            && swift.contains("extension DeveloperToolsSupport.ImageResource")
    );
    assert!(!swift.contains("struct ImageResource:"));
}

#[test]
fn swift_mode_prioritizes_symbols_and_reports_skipped_assets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, data) in [
        ("Raw.textureset", r#"{"textures":[]}"#),
        ("Faces.cubetextureset", r#"{"textures":[]}"#),
        ("Level.mipmapset", r#"{"levels":[]}"#),
        ("Scene.arresourcegroup", r#"{"resources":[]}"#),
        (
            "Main.appiconset",
            r#"{"images":[{"filename":"missing.png"}]}"#,
        ),
    ] {
        let set = root.join("A.xcassets").join(name);
        fs::create_dir_all(&set).unwrap();
        fs::write(set.join("Contents.json"), data).unwrap();
    }
    let out = invoke(
        root,
        &[
            "--swift-compatibility",
            "--compile",
            "out",
            "--generate-swift-asset-symbols",
            "out.swift",
            "--export-dependency-info",
            "deps",
            "A.xcassets",
        ],
    );
    assert!(out.status.success(), "{:?}", out.stderr);
    assert!(root.join("out.swift").exists());
    assert!(!root.join("out").exists() && !root.join("deps").exists());
    let out = invoke(
        root,
        &[
            "--swift-compatibility",
            "--compile",
            "out",
            "--app-icon",
            "Main",
            "A.xcassets",
        ],
    );
    assert!(out.status.success(), "{:?}", out.stderr);
    let report = plist(&out);
    assert_eq!(
        report["com.apple.actool.warnings"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(
        report["com.apple.actool.notices"][0]["description"]
            .as_str()
            .unwrap()
            .contains("--output-partial-info-plist")
    );
    assert!(root.join("out/Assets.car").is_file());
    assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 1);
}

#[test]
fn diagnostics_locate_the_asset_in_the_second_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("A.xcassets")).unwrap();
    let path = root.join("B.xcassets/Group/Broken.imageset");
    fs::create_dir_all(&path).unwrap();
    let run = || {
        invoke(
            root,
            &[
                "--compile",
                "out",
                "--output-format",
                "human-readable-text",
                "A.xcassets",
                "B.xcassets",
            ],
        )
    };
    for contents in ["{", r#"{"images":[{"filename":"missing.png"}]}"#] {
        fs::write(path.join("Contents.json"), contents).unwrap();
        let result = run();
        assert!(!result.status.success());
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(
            text.contains("B.xcassets:./Group/Broken.imageset: error: "),
            "{text}"
        );
    }
    fs::write(path.join("Contents.json"), r#"{"images":[]}"#).unwrap();
    fs::create_dir(root.join("B.xcassets/Map.textureset")).unwrap();
    let warning = invoke(
        root,
        &[
            "--swift-compatibility",
            "--compile",
            "out",
            "--output-format",
            "human-readable-text",
            "A.xcassets",
            "B.xcassets",
        ],
    );
    assert!(warning.status.success());
    assert!(
        String::from_utf8(warning.stdout)
            .unwrap()
            .contains("B.xcassets:./Map.textureset: warning: ")
    );
}
