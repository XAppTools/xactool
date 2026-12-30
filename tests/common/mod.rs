pub fn be(data: &[u8], i: usize) -> usize {
    u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize
}
pub fn le(data: &[u8], i: usize) -> usize {
    u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize
}

// Follow the published block index, never scan for payload signatures.
pub fn block(data: &[u8], id: usize) -> &[u8] {
    let pos = be(data, 16) + 4 + 8 * id;
    let offset = be(data, pos);
    &data[offset..offset + be(data, pos + 4)]
}
pub fn variables(data: &[u8]) -> std::collections::BTreeMap<&str, &[u8]> {
    assert_eq!(&data[..8], b"BOMStore");
    let mut pos = be(data, 24);
    let count = be(data, pos);
    pos += 4;
    let mut vars = std::collections::BTreeMap::new();
    for _ in 0..count {
        let id = be(data, pos);
        let len = data[pos + 4] as usize;
        pos += 5;
        vars.insert(
            std::str::from_utf8(&data[pos..pos + len]).unwrap(),
            block(data, id),
        );
        pos += len;
    }
    assert_eq!(pos, data.len());
    vars
}
pub fn renditions(data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let vars = variables(data);
    let header = vars["CARHEADER"];
    assert_eq!(&header[..4], b"RATC");
    let tree = vars["RENDITIONS"];
    let mut pending = vec![be(tree, 8)];
    let mut previous = 0;
    let mut next = 0;
    assert_eq!(be(tree, 16), le(header, 16));
    let mut rows = vec![];
    while let Some(id) = pending.pop() {
        let leaf = block(data, id);
        let n = u16::from_be_bytes(leaf[2..4].try_into().unwrap()) as usize;
        assert!(n <= 256);
        if leaf[..2] == [0, 0] {
            assert_eq!(&leaf[4..12], &[0; 8]);
            pending.extend((0..=n).rev().map(|i| be(leaf, 12 + 8 * i)));
            continue;
        }
        assert_eq!(&leaf[..2], &[0, 1]);
        if previous != 0 {
            assert_eq!(next, id);
        }
        assert_eq!(be(leaf, 8), previous);
        previous = id;
        next = be(leaf, 4);
        for i in 0..n {
            let value = block(data, be(leaf, 12 + i * 8));
            let key = block(data, be(leaf, 16 + i * 8));
            assert_eq!(&value[..4], b"ISTC");
            let end = 176 + 4 * le(value, 172);
            assert_eq!(le(value, 176), 0);
            for pos in (176..end).step_by(4) {
                assert!(le(value, pos) <= le(value, pos + 4));
            }
            assert_eq!(value.len(), end + 4 + le(value, 168) + le(value, end));
            assert_eq!(key.len(), 2 * le(vars["KEYFORMAT"], 8));
            let start = 16 + 8 * n + i * key.len();
            assert_eq!(key, &leaf[start..start + key.len()]);
            rows.push((key, value));
        }
    }
    assert_eq!(next, 0);
    assert_eq!(rows.len(), be(tree, 16));
    rows
}
pub fn pixels(csi: &[u8]) -> Vec<u8> {
    let payload = &csi[184 + le(csi, 168)..];
    assert_eq!(&payload[..4], b"MLEC");
    if le(payload, 8) == 11 && &csi[24..28] == b" 8AG" {
        let (w, h) = (le(csi, 12), le(csi, 16));
        let n = w * h;
        assert_eq!(&payload[32..36], b"dmp2");
        assert_eq!(le(payload, 20), 2);
        assert_eq!(&payload[37..40], &[1, 10, 2]);
        assert_eq!(le(payload, 40), w | (h << 16));
        let mut raw = Vec::new();
        if payload[36] == 1 {
            raw.extend_from_slice(&payload[44..]);
            assert_eq!(raw.len(), n * 2);
        } else {
            let size = if payload[36] == 2 {
                (3 * n + h).next_multiple_of(16)
            } else {
                n * 2
            };
            assert_eq!(le(payload, 44), payload.len() - 48);
            let mut frame = Vec::new();
            if size < 4096 {
                frame.extend(b"bvxn");
                frame.extend((size as u32).to_le_bytes());
                frame.extend(&payload[44..]);
                frame.extend(b"bvx$");
            } else {
                frame.extend(&payload[48..]);
            }
            lzfse_rust::decode_bytes(&frame, &mut raw).unwrap();
            assert_eq!(raw.len(), size);
        }
        let stride = (2 * w).next_multiple_of(32);
        let mut result = vec![0; stride * h];
        for i in 0..n {
            let (x, y) = (i % w, i / w);
            let j = y * stride + 2 * x;
            if matches!(payload[36], 1 | 3) {
                result[j..j + 2].copy_from_slice(&raw[2 * i..2 * i + 2]);
                continue;
            }
            assert_eq!(payload[36], 2);
            let left = if x == 0 { 0 } else { result[j - 2] as i32 };
            let up = if y == 0 { 0 } else { result[j - stride] as i32 };
            let ul = if y * x == 0 {
                0
            } else {
                result[j - stride - 2] as i32
            };
            let base = match raw[n + y] {
                0 => 0,
                2 => left,
                3 => up,
                1 | 4 if x == 0 => up,
                1 if (up - ul).abs() <= (left - ul).abs() => left,
                1 => up,
                4 => (left + up + 1) / 2,
                _ => panic!("invalid GA8 predictor"),
            };
            let code = i32::from(raw[n + h + i]) * 256 + i32::from(raw[2 * n + h + i]);
            result[j] = (base + if code % 2 == 0 { code / 2 } else { -(code / 2) })
                .try_into()
                .unwrap();
            result[j + 1] = raw[i];
        }
        return result;
    }
    let mut pos = 16;
    let mut result = vec![];
    for _ in 0..le(payload, 12) {
        assert_eq!(&payload[pos..pos + 4], b"KCBC");
        let len = le(payload, pos + 16);
        pos += 20;
        lzfse_rust::decode_bytes(&payload[pos..pos + len], &mut result).unwrap();
        pos += len;
    }
    assert_eq!(pos, payload.len());
    result
}
