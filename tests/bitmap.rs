//! Hand-built uncompressed LZFSE blocks exercise the CAR reader without
//! depending on xactool's choice of a particular compressor.
#[path = "common/bitmap.rs"]
mod decoder;
use decoder::bitmap;
fn put(data: &mut Vec<u8>, n: usize) {
    data.extend((n as u32).to_le_bytes())
}
fn strip(data: &mut Vec<u8>, raw: &[u8]) {
    put(data, raw.len() + 12);
    data.extend(b"bvx-");
    put(data, raw.len());
    data.extend(raw);
    data.extend(b"bvx$");
}
fn stream(w: u16, rows: u16, mode: u8, fmt: u8) -> Vec<u8> {
    let mut data = b"dmp2".to_vec();
    data.extend([mode, 1, 10, fmt]);
    data.extend(w.to_le_bytes());
    data.extend(rows.to_le_bytes());
    data
}
fn csi(w: usize, h: usize, fmt: &[u8; 4], streams: Vec<(usize, Vec<u8>)>) -> Vec<u8> {
    let mut record = vec![0; 184];
    record[..4].copy_from_slice(b"ISTC");
    record[12..16].copy_from_slice(&(w as u32).to_le_bytes());
    record[16..20].copy_from_slice(&(h as u32).to_le_bytes());
    record[24..28].copy_from_slice(fmt);
    let chunks = streams.len() > 1;
    record.extend(b"MLEC");
    put(&mut record, usize::from(chunks));
    put(&mut record, 11);
    put(
        &mut record,
        if chunks {
            streams.len()
        } else {
            streams[0].1.len() + 16
        },
    );
    for (rows, stream) in streams {
        if chunks {
            record.extend(b"KCBC");
            record.extend([0; 8]);
            put(&mut record, rows);
            put(&mut record, 16 + stream.len())
        }
        put(&mut record, 1);
        put(&mut record, stream[7] as usize);
        put(&mut record, stream.len());
        put(&mut record, 0);
        record.extend(stream);
    }
    let size = (record.len() - 184) as u32;
    record[180..184].copy_from_slice(&size.to_le_bytes());
    record
}
#[test]
fn raw_and_direct_strips_cross_chunk_boundaries() {
    let mut raw = stream(1024, 1, 1, 4);
    raw.extend([1, 2, 3, 255].repeat(1024));
    let mut direct = stream(1024, 1, 3, 4);
    strip(&mut direct, &[4, 5, 6, 255].repeat(1024));
    strip(&mut direct, &[7, 8, 9, 255].repeat(1024));
    let bytes = csi(1024, 3, b"BGRA", vec![(1, raw), (2, direct)]);
    let expected = [[1, 2, 3, 255], [4, 5, 6, 255], [7, 8, 9, 255]]
        .into_iter()
        .flat_map(|p| p.repeat(1024))
        .collect::<Vec<_>>();
    assert_eq!(bitmap(&bytes).unwrap(), expected);
    for cut in [0, 184, 199, 210, bytes.len() - 1] {
        assert!(bitmap(&bytes[..cut]).is_err());
    }
}
#[test]
fn indexed_separate_alpha_rejects_bad_indices() {
    let mut palette = stream(64, 32, 4, 4);
    palette.extend([1, 0, 3, 0, 30, 20, 10, 0]);
    let mut samples = vec![128; 2048];
    samples.extend([0; 2048]);
    strip(&mut palette, &samples);
    let mut bytes = csi(64, 32, b"BGRA", vec![(32, palette)]);
    assert_eq!(bitmap(&bytes).unwrap(), [30, 20, 10, 128].repeat(2048));
    let last = bytes.len() - 5;
    bytes[last] = 1;
    assert!(bitmap(&bytes).is_err());
}
#[test]
fn predictive_color_signed_planes_and_half_floats() {
    for (fmt, tag) in [(b"BGRA", 4), (b"WBGR", 20)] {
        let mut data = stream(128, 5, 2, tag);
        let n = 128 * 5;
        let mut raw = vec![0; (7 * n + 5usize).next_multiple_of(16)];
        raw[..n].fill(255);
        raw[n..n + 5].copy_from_slice(&[0, 1, 2, 3, 4]);
        for i in (0..128).chain([256]) {
            let j = n + 5 + 3 * n + 3 * i;
            // Y=60, Co=-10 and Cg=5 give channels 45, 65 and 65.
            raw[j..j + 3].copy_from_slice(&[120, 21, 10]);
        }
        // Average predictor truncates (-10 - 10 + 1) / 2 to -9.
        // Encode a residual of -1 for Co after the first column.
        for i in 513..n {
            raw[n + 5 + 3 * n + 3 * i + 1] = 3;
        }
        strip(&mut data, &raw);
        let record = csi(128, 5, fmt, vec![(5, data)]);
        let decoded = bitmap(&record).unwrap();
        if tag == 4 {
            assert_eq!(decoded, [45, 65, 65, 255].repeat(n))
        } else {
            let sample = [45., 65., 65., 512.]
                .map(|v| half::f16::from_f32(v / 512.).to_le_bytes())
                .concat();
            assert_eq!(decoded, sample.repeat(n))
        }
    }
}
