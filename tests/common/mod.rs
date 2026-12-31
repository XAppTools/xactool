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
mod bitmap;
pub fn pixels(csi: &[u8]) -> Vec<u8> {
    let tight = bitmap::bitmap(csi).unwrap();
    let height = le(csi, 16);
    let row = tight.len() / height;
    let stride = row.next_multiple_of(32);
    let mut result = vec![0; stride * height];
    for (src, dst) in tight.chunks_exact(row).zip(result.chunks_exact_mut(stride)) {
        dst[..row].copy_from_slice(src);
    }
    result
}
