//! Independent decoder for the offline CAR comparison. See the format notes
//! in rules_applecross/docs/clean-room/actool.md (dmp2 and 16-bit renditions).
use anyhow::{Context, Result, bail, ensure};
use std::io::Read;

fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, rest) = input.split_at_checked(n).context("truncated bitmap")?;
    *input = rest;
    Ok(head)
}
fn word(data: &[u8], i: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(data.get(i..i + 4).context("missing word")?.try_into()?) as usize)
}
fn expand(encoded: &[u8], n: usize, short: bool) -> Result<Vec<u8>> {
    let mut frame = Vec::new();
    let input = if short {
        frame.extend(b"bvxn");
        frame.extend((n as u32).to_le_bytes());
        frame.extend((encoded.len() as u32).to_le_bytes());
        frame.extend(encoded);
        frame.extend(b"bvx$");
        &frame[..]
    } else {
        encoded
    };
    let mut raw = Vec::with_capacity(n);
    let mut reader = lzfse_rust::LzfseRingDecoder::default();
    reader
        .reader_bytes(input)
        .take(n as u64 + 1)
        .read_to_end(&mut raw)?;
    ensure!(raw.len() == n, "decoded {} bytes, expected {n}", raw.len());
    Ok(raw)
}
fn predict(raw: &[u8], w: usize, h: usize, b: usize, out: &mut Vec<u8>) -> Result<()> {
    let n = w * h;
    let channels = if b == 2 { 1 } else { 3 };
    let mut row = vec![[0i32; 3]; w];
    for y in 0..h {
        let code = raw[n + y];
        ensure!(code <= 4, "unknown predictor {code}");
        let mut left = [0; 3];
        let mut ul = [0; 3];
        for (x, above) in row.iter_mut().enumerate() {
            let i = y * w + x;
            let mut v = match code {
                0 => [0; 3],
                2 => left,
                _ if x == 0 => *above,
                _ if y == 0 => left,
                1 if (above[0] - ul[0]).abs() <= (left[0] - ul[0]).abs() => left,
                4 => std::array::from_fn(|j| (left[j] + above[j] + 1) / 2),
                _ => *above,
            };
            for (c, value) in v.iter_mut().enumerate().take(channels) {
                let j = n + h + i * channels + c;
                let z = i32::from(u16::from_be_bytes([raw[j], raw[j + n * channels]]));
                *value += if z & 1 == 0 { z / 2 } else { -(z / 2) };
                ensure!(value.abs() <= 65535, "predictor exceeds the sample range");
            }
            ul = *above;
            *above = v;
            left = v;
            let [l, co, cg] = v;
            let a = raw[i];
            if b == 2 {
                out.extend([u8::try_from(l)?, a]);
                continue;
            }
            for c in [l - cg + co, l + cg, l - cg - co] {
                if b == 8 {
                    out.extend(half::f16::from_f32(c as f32 / 512.).to_le_bytes())
                } else {
                    out.push(c.clamp(0, 255) as u8)
                }
            }
            if b == 8 {
                out.extend(half::f16::from_f32(f32::from(a) / 255.).to_le_bytes())
            } else {
                out.push(a)
            }
        }
    }
    Ok(())
}

fn deep(mut input: &[u8], w: usize, h: usize, b: usize, out: &mut Vec<u8>) -> Result<()> {
    let prefix = take(&mut input, 16)?;
    let fmt = if b == 8 { 20 } else { b };
    ensure!(
        word(prefix, 0)? == 1
            && word(prefix, 4)? == fmt
            && word(prefix, 8)? == input.len()
            && word(prefix, 12)? == 0,
        "invalid dmp2 wrapper"
    );
    let header = take(&mut input, 12)?;
    ensure!(
        &header[..4] == b"dmp2"
            && header[5..8] == [1, 10, fmt as u8]
            && word(header, 8)? & 65535 == w,
        "invalid dmp2 header"
    );
    let rows = word(header, 8)? >> 16;
    ensure!(rows > 0 && rows <= h, "invalid strip height");
    let mode = header[4];
    if mode == 1 {
        ensure!(input.len() == w * h * b, "wrong raw size");
        out.extend(input);
        return Ok(());
    }
    let mut table = &[][..];
    let mut separate = false;
    if mode == 4 {
        let spec = word(take(&mut input, 4)?, 0)?;
        let count = spec & 65535;
        separate = spec >> 16 == 3;
        ensure!(
            b == 4 && (1..=256).contains(&count) && (separate || spec >> 16 == 4),
            "invalid palette"
        );
        table = take(&mut input, count * 4)?;
    }
    for y in (0..h).step_by(rows) {
        let height = rows.min(h - y);
        let n = w * height;
        let size = match mode {
            2 => (n * if b == 2 { 3 } else { 7 } + height).next_multiple_of(16),
            3 => n * b,
            4 => n * (1 + usize::from(separate)),
            _ => bail!("unknown dmp2 mode {mode}"),
        };
        let len = word(take(&mut input, 4)?, 0)?;
        let raw = expand(take(&mut input, len)?, size, size < 4096)?;
        match mode {
            2 => predict(&raw, w, height, b, out)?,
            3 => out.extend(raw),
            _ => {
                for (i, &index) in raw[raw.len() - n..].iter().enumerate() {
                    let j = 4 * usize::from(index);
                    let color = table.get(j..j + 4).context("palette index out of bounds")?;
                    out.extend(&color[..3]);
                    out.push(if separate { raw[i] } else { color[3] });
                }
            }
        }
    }
    ensure!(input.is_empty(), "trailing dmp2 data");
    Ok(())
}
pub fn bitmap(csi: &[u8]) -> Result<Vec<u8>> {
    let (w, h) = (word(csi, 12)?, word(csi, 16)?);
    let b = match csi.get(24..28) {
        Some(b"BGRA") => 4,
        Some(b"WBGR") => 8,
        Some(b" 8AG") => 2,
        _ => bail!("unknown format"),
    };
    ensure!(w > 0 && h > 0 && w <= 67108864 / h, "invalid dimensions");
    let mut input = csi
        .get(184 + word(csi, 168)?..)
        .context("invalid CSI length")?;
    ensure!(input.len() == word(csi, 180)?, "bad CSI payload size");
    let header = take(&mut input, 16)?;
    ensure!(&header[..4] == b"MLEC", "expected MLEC");
    let chunks = word(header, 4)? & 1 == 1;
    let method = word(header, 8)?;
    let count = word(header, 12)?;
    let mut out = Vec::new();
    let mut remaining = h;
    for _ in 0..if chunks { count } else { 1 } {
        let (rows, len) = if chunks {
            let chunk = take(&mut input, 20)?;
            ensure!(&chunk[..4] == b"KCBC", "missing chunk");
            (word(chunk, 12)?, word(chunk, 16)?)
        } else {
            (h, count)
        };
        ensure!(rows > 0 && rows <= remaining, "invalid chunk rows");
        remaining -= rows;
        let data = take(&mut input, len)?;
        match method {
            11 => deep(data, w, rows, b, &mut out)?,
            0 | 4 => {
                let stride = (w * b).next_multiple_of(32);
                let decoded;
                let pixels = if method == 4 {
                    decoded = expand(data, stride * rows, false)?;
                    &decoded[..]
                } else {
                    data
                };
                ensure!(pixels.len() == stride * rows, "incorrect stride");
                for line in pixels.chunks_exact(stride) {
                    out.extend(&line[..w * b]);
                }
            }
            1 => {
                for y in 0..rows {
                    let mut r = data
                        .get(word(data, 12 + y * 4)?..)
                        .context("invalid row offset")?;
                    let mut left = w;
                    while left > 0 {
                        let tag = word(take(&mut r, 4)?, 0)?;
                        let n = tag & 0x7fff_ffff;
                        ensure!(n > 0 && n <= left, "invalid run");
                        left -= n;
                        if n == tag {
                            out.extend(take(&mut r, n * b)?)
                        } else {
                            let p = take(&mut r, b)?;
                            for _ in 0..n {
                                out.extend(p)
                            }
                        }
                    }
                }
            }
            _ => bail!("unsupported MLEC method {method}"),
        }
    }
    ensure!(
        input.is_empty() && remaining == 0 && out.len() == w * h * b,
        "incomplete bitmap"
    );
    Ok(out)
}
