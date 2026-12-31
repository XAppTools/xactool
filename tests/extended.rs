mod common;
use common::*;
use serde_json::json;
use std::{fmt::Write, fs, process::Command};

fn pdf() -> String {
    let stream = "1 0 0 rg 0 0 12 6 re f\n";
    let mut data = "%PDF-1.4\n".to_string();
    let mut offsets = vec![];
    for body in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 12 6] /Resources << >> /Contents 4 0 R >>",
        &format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
    ] {
        offsets.push(data.len());
        writeln!(data, "{} 0 obj\n{body}\nendobj", offsets.len()).unwrap();
    }
    let start = data.len();
    data.push_str("xref\n0 5\n0000000000 65535 f \n");
    for pos in offsets {
        writeln!(data, "{pos:010} 00000 n ").unwrap();
    }
    writeln!(
        data,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    data
}
#[test]
fn pdf_symbol_template_and_data_compile_in_one_windows_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (dir,file,bytes,contents) in [
 ("Card.imageset","card.pdf",pdf(),json!({"images":[{"filename":"card.pdf","idiom":"universal"}]})),
 ("Mark.symbolset","mark.svg",r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="100"><g id="Symbols"><g id="Regular-M" transform="translate(30,40)"><rect width="8" height="5" fill="blue"/></g><g id="Bold-M"><rect width="30" height="30" fill="red"/></g></g></svg>"#.into(),json!({"symbols":[{"filename":"mark.svg","idiom":"universal"}]})),
 ("Config.dataset","config.json",r#"{"key":"sample"}"#.into(),json!({"data":[{"filename":"config.json","universal-type-identifier":"public.json","idiom":"universal"}]}))
 ]{
 let dir=root.join("A.xcassets").join(dir);
 fs::create_dir_all(&dir).unwrap();
 fs::write(dir.join(file),bytes).unwrap();
 fs::write(dir.join("Contents.json"),contents.to_string()).unwrap();
 }
    let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(root)
        .args([
            "--compile",
            "out",
            "--platform",
            "iphoneos",
            "--generate-swift-asset-symbols",
            "out.swift",
            "A.xcassets",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(root.join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 8);
    assert_eq!(
        rows.iter()
            .filter(|(k, c)| &c[24..28] == b" FDP" && k[4] == 0 && k[k.len() - 2] == 181)
            .count(),
        1
    );
    let mut counts = [0; 3];
    for (key, csi) in rows {
        let scale = key[4] as usize;
        match &csi[24..28] {
            b" FDP" => assert_eq!(le(csi, 36), 9),
            b"ATAD" => {
                counts[2] += 1;
                assert_eq!(le(csi, 36), 1000);
                assert_eq!(le(csi, 200), 1005);
                assert_eq!(&csi[216..228], b"public.json\0");
                let pos = 184 + le(csi, 168);
                assert_eq!(&csi[pos..pos + 4], b"DWAR");
                assert_eq!(&csi[pos + 12..], br#"{"key":"sample"}"#);
            }
            b"BGRA" => {
                let (w, h) = (le(csi, 12), le(csi, 16));
                let px = pixels(csi);
                if csi[40..].starts_with(b"card.pdf") {
                    counts[0] += 1;
                    assert_eq!((w, h), (12 * scale, 6 * scale));
                    assert_eq!(&px[..4], &[0, 0, 255, 255]);
                } else {
                    counts[1] += 1;
                    assert_eq!((w, h), (8 * scale, 5 * scale));
                    assert_eq!(&px[..4], &[255, 0, 0, 255]);
                }
            }
            _ => panic!("Unexpected entry"),
        }
    }
    assert_eq!(counts, [3, 3, 1]);
    let swift = fs::read_to_string(root.join("out.swift")).unwrap();
    assert!(swift.contains("static let card") && swift.contains("static let mark"));
    assert!(!swift.contains("Config"));
}

#[test]
fn preserved_pdf_source_round_trips_alongside_all_raster_scales() {
    let dir = tempfile::tempdir().unwrap();
    let set = dir.path().join("A.xcassets/Card.imageset");
    fs::create_dir_all(&set).unwrap();
    let source = pdf();
    fs::write(set.join("card.pdf"), &source).unwrap();
    fs::write(set.join("Contents.json"),json!({"properties":{"preserves-vector-representation":true},"images":[{"filename":"card.pdf"}]}).to_string()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
        .current_dir(dir.path())
        .env("PATH", "")
        .args(["--compile", "out", "A.xcassets"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(dir.path().join("out/Assets.car")).unwrap();
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 4);
    let (key, csi) = rows.iter().find(|(_, v)| &v[24..28] == b" FDP").unwrap();
    assert_eq!(key[4], 1);
    assert_eq!(key[key.len() - 2], 42);
    assert_eq!(le(csi, 36), 9);
    let raw = &csi[184 + le(csi, 168)..];
    assert_eq!(&raw[..4], b"DWAR");
    assert_eq!(le(raw, 8), raw.len() - 12);
    let mut decoded = vec![];
    lzfse_rust::decode_bytes(&raw[12..], &mut decoded).unwrap();
    assert_eq!(decoded, source.as_bytes());
}

#[test]
fn vector_sources_follow_declared_scales_and_explicit_bitmaps() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("A.xcassets");
    let set = catalog.join("Card.imageset");
    fs::create_dir_all(&set).unwrap();
    fs::write(set.join("a.pdf"), pdf()).unwrap();
    fs::write(set.join("b.pdf"), pdf().replace("12 6", "24 12")).unwrap();
    image::RgbaImage::from_pixel(8, 9, image::Rgba([18, 30, 40, 255]))
        .save(set.join("c.png"))
        .unwrap();
    let build = |images: serde_json::Value, preserve: bool| {
        fs::write(
            set.join("Contents.json"),
            json!({"images":images,"properties":{"preserves-vector-representation":preserve}})
                .to_string(),
        )
        .unwrap();
        xactool::XCAssetCompiler::new("17.0")
            .compile(catalog.clone())
            .unwrap()
            .files
            .remove(std::path::Path::new("Assets.car"))
            .unwrap()
    };
    let bytes = build(
        json!([{"filename":"b.pdf","scale":"2x"},{"filename":"a.pdf","scale":"1x"}]),
        true,
    );
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 5);
    for (key, c) in rows {
        let scale = key[4] as usize;
        assert!(c[40..].starts_with(if scale == 2 { b"b.pdf" } else { b"a.pdf" }));
        if &c[24..28] == b" FDP" {
            assert!(matches!(scale, 1 | 2));
            assert_eq!(key[key.len() - 2], 42);
        } else {
            assert_eq!(
                (le(c, 12), le(c, 16), le(c, 8)),
                (12 * scale, 6 * scale, 0x114)
            );
        }
    }
    let bytes = build(
        json!([{"filename":"b.pdf","scale":"2x"},{"filename":"c.png","scale":"2x"}]),
        false,
    );
    let rows = renditions(&bytes);
    assert_eq!(rows.len(), 4);
    for (key, c) in rows {
        match key[4] {
            0 => assert_eq!(&c[24..28], b" FDP"),
            2 => assert_eq!((le(c, 12), le(c, 16)), (8, 9)),
            s => assert_eq!((le(c, 12), le(c, 16)), (12 * s as usize, 6 * s as usize)),
        }
    }
}

#[test]
fn custom_renderer_receives_only_missing_scales_and_exact_dimensions() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = dir.path().join("A.xcassets");
    let set = catalog.join("Mark.imageset");
    fs::create_dir_all(&set).unwrap();
    fs::write(
        set.join("mark.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="2.1" height="3.1"/>"#,
    )
    .unwrap();
    image::RgbaImage::new(4, 6)
        .save(set.join("two.png"))
        .unwrap();
    fs::write(set.join("Contents.json"),json!({"images":[{"filename":"mark.svg"},{"filename":"two.png","scale":"2x"}],"properties":{"preserves-vector-representation":true}}).to_string()).unwrap();
    let mut compiler = xactool::XCAssetCompiler::new("16.0");
    compiler.rasterizer = Some(Box::new(|_, w, h, rgba| {
        assert!(matches!((w, h), (3, 4) | (7, 10)));
        for p in rgba.chunks_exact_mut(4) {
            p.copy_from_slice(&[12, 34, 56, 255]);
        }
        Ok(())
    }));
    let result = compiler.compile_catalogs(vec![catalog], None).unwrap();
    let rows = renditions(&result.files[std::path::Path::new("Assets.car")]);
    assert_eq!(rows.len(), 4);
    for (k, c) in rows {
        if &c[24..28] == b" GVS" {
            assert_eq!(k[k.len() - 2], 42);
        } else if k[4] == 2 {
            assert_eq!(le(c, 8), 0x110);
        } else {
            assert_eq!(&pixels(c)[..4], &[56, 34, 12, 255]);
        }
    }
}

#[test]
fn shared_pdf_replays_paths_and_keeps_unsupported_paint() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cat = root.join("Art.xcassets");
    let dir = cat.join("Drawing.imageset");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Contents.json"),json!({"images":[{"filename":"p.pdf","idiom":"universal"}],"properties":{"preserves-vector-representation":true}}).to_string()).unwrap();
    let input = pdf();
    for (raw, supported) in [
        (input.replace("1 0 0 rg", "0 g     "), true),
        (input, false),
    ] {
        fs::write(dir.join("p.pdf"), &raw).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_xactool"))
            .current_dir(root)
            .args([
                "--target-device",
                "iphone",
                "--target-device",
                "ipad",
                "--compile",
                "out",
                "Art.xcassets",
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let bytes = fs::read(root.join("out/Assets.car")).unwrap();
        let rows = renditions(&bytes);
        let pdf = rows.iter().find(|(_, b)| &b[24..28] == b" FDP").unwrap().1;
        let payload = &pdf[184 + le(pdf, 168)..];
        assert_eq!(&payload[..4], b"DWAR");
        assert_eq!(le(payload, 4), 0);
        if supported {
            let normalized = &payload[12..];
            assert!(normalized.starts_with(b"%PDF-1.3"));
            let doc = lopdf::Document::load_mem(normalized).unwrap();
            assert_eq!(
                doc.get_page_content(doc.get_pages()[&1]).unwrap(),
                b"q Q q 0 0 12 6 re f Q\n"
            );
            let bitmap = rows
                .iter()
                .find(|(_, b)| le(b, 20) == 100 && le(b, 36) == 12)
                .unwrap()
                .1;
            assert_eq!(&bitmap[24..28], b" 8AG");
            assert_eq!(&pixels(bitmap)[..24], &[0, 255].repeat(12));
        } else {
            assert_eq!(&payload[12..], raw.as_bytes())
        }
    }
}
