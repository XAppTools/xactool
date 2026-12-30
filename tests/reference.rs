//! Fingerprints of actool 27.3 outputs in xtool-org/AssetKit 661f97b,
//! Tests/AssetKitTests/Fixtures/Reference/Symbols. Recreate only the metadata.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn catalog(root: &Path) {
    for group in ["", "---", "Icons", "Brand", "Brand/Dark", "Brand/Plain"] {
        let path = root.join(group);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("Contents.json"),
            json!({"properties":{"provides-namespace":!matches!(group,""|"Brand/Plain")}})
                .to_string(),
        )
        .unwrap();
    }
    for name in [
        "+",
        "1stColor",
        "Accent Color",
        "Gray",
        "Brand/Plain/Inner",
        "---/Lost",
        "Brand/Primary",
        "Red Color",
        "RedColor",
        "Brand/Dark/Shadow",
        "Sys",
        "default",
        "label",
        "my_color",
    ] {
        let path = root.join(format!("{name}.colorset"));
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("Contents.json"),
            r#"{"colors":[{"idiom":"universal","color":{"reference":"systemRedColor"}}]}"#,
        )
        .unwrap();
    }
    for name in ["HTTPServer Image", "Logo", "Icons/Star", "checkmark"] {
        let path = root.join(format!("{name}.imageset"));
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("Contents.json"),
            r#"{"images":[{"filename":"a.png","scale":"1x","idiom":"universal"}]}"#,
        )
        .unwrap();
    }
}

#[test]
fn apple_symbol_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let input = root.join("Symbols.xcassets");
    catalog(&input);
    for (mode, version, extensions, expected) in [
        (
            "extensions",
            "17.0",
            true,
            "eba4a6c79c1fefe0c50a42ca987934c40195a8742c319350f3220da63ac59c2b",
        ),
        (
            "no-extensions",
            "17.0",
            false,
            "7826a1ef3c07104428c6d1d382beec1c4bcd6bbe0965e1542fc4d74996c435c6",
        ),
        (
            "backwards",
            "16.0",
            true,
            "0bd3662fa5e614047793be5013375d2c4f3f809d9f277193a32b4486283f2b5c",
        ),
        (
            "uikit-swiftui-no-warnings",
            "16.0",
            false,
            "222e788f0cd1ca8a6e1779952bae9fc4c9baddbf8ab8363dae6b7b4cad24c291",
        ),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xactool"));
        cmd.current_dir(root).args([
            "--minimum-deployment-target",
            version,
            "--target-device",
            "iphone",
            "--bundle-identifier",
            "com.example.app",
            "--generate-swift-asset-symbols",
            "out.swift",
            "--generate-objc-asset-symbols",
            "out.h",
            "--generate-asset-symbol-index",
            "index.plist",
        ]);
        if !extensions {
            cmd.args(["--generate-swift-asset-symbol-extensions", "NO"]);
        }
        if mode.starts_with("uikit") {
            cmd.args([
                "--generate-asset-symbol-framework-support",
                "UIKit",
                "--generate-asset-symbol-framework-support",
                "SwiftUI",
                "--generate-asset-symbol-warnings",
                "NO",
            ]);
        }
        let result = cmd.arg(&input).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut index: Value = plist::from_file(root.join("index.plist")).unwrap();
        for kind in ["images", "colors"] {
            for row in index[kind].as_array_mut().unwrap() {
                assert_eq!(Path::new(row["catalogPath"].as_str().unwrap()), input);
                row["catalogPath"] = json!("CATALOG");
            }
        }
        let mut hash = Sha256::new();
        for path in ["out.swift", "out.h"] {
            hash.update(fs::read(root.join(path)).unwrap());
            hash.update([0]);
        }
        hash.update(serde_json::to_vec(&index).unwrap());
        assert_eq!(
            hash.finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            expected,
            "{mode}"
        );
    }
}
