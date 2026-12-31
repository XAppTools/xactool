//! Apple optimized PNGs use raw DEFLATE and premultiplied BGRA scanlines.
use anyhow::{Context, Result, bail, ensure};
use flate2::{Crc, read::DeflateDecoder};
use image::RgbaImage;
use std::io::Read;

pub fn decode(bytes: &[u8]) -> Result<RgbaImage> {
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "Invalid CgBI signature"
    );
    let mut input = &bytes[8..];
    let mut opaque = false;
    let mut size = None;
    let mut compressed = Vec::new();
    loop {
        let n = u32::from_be_bytes(
            input
                .get(..4)
                .context("Truncated CgBI length")?
                .try_into()?,
        ) as usize;
        let chunk = input
            .split_off(..n.checked_add(12).context("CgBI chunk overflow")?)
            .context("Truncated CgBI chunk")?;
        let mut crc = Crc::default();
        crc.update(&chunk[4..8 + n]);
        ensure!(
            crc.sum() == u32::from_be_bytes(chunk[8 + n..].try_into()?),
            "Invalid CgBI CRC"
        );
        let body = &chunk[8..8 + n];
        match &chunk[4..8] {
            b"IHDR" => {
                ensure!(
                    size.is_none()
                        && n == 13
                        && body[8] == 8
                        && matches!(body[9], 2 | 6)
                        && body[10..] == [0; 3],
                    "Expected non-interlaced RGB or RGBA CgBI"
                );
                let w = u32::from_be_bytes(body[..4].try_into()?);
                let h = u32::from_be_bytes(body[4..8].try_into()?);
                crate::assets::dimensions(w, h)?;
                size = Some((w, h, if body[9] == 6 { 4 } else { 3 }));
            }
            b"IDAT" => compressed.extend_from_slice(body),
            b"IEND" => {
                ensure!(n == 0 && input.is_empty(), "Invalid CgBI end");
                break;
            }
            b"CgBI" => opaque = body == 0x50002006u32.to_be_bytes(),
            b"PLTE" => {}
            tag => ensure!(tag[0].is_ascii_lowercase(), "Unknown critical CgBI chunk"),
        }
    }
    let (w, h, bpp) = size.context("Missing CgBI header")?;
    let mut stream = DeflateDecoder::new(&compressed[..]);
    let mut image = RgbaImage::new(w, h);
    let stride = w as usize * bpp;
    let mut previous = vec![0u8; stride];
    let mut current = vec![0u8; stride];
    for row in image.rows_mut() {
        let mut filter = [0];
        stream.read_exact(&mut filter)?;
        stream.read_exact(&mut current)?;
        for i in 0..stride {
            let (l, ul) = if i >= bpp {
                (current[i - bpp], previous[i - bpp])
            } else {
                (0, 0)
            };
            let u = previous[i];
            let prediction = match filter[0] {
                0 => 0,
                1 => l,
                2 => u,
                3 => ((u16::from(l) + u16::from(u)) / 2) as u8,
                4 => {
                    let p = i16::from(l) + i16::from(u) - i16::from(ul);
                    [l, u, ul]
                        .into_iter()
                        .min_by_key(|&v| p.abs_diff(i16::from(v)))
                        .unwrap()
                }
                _ => bail!("Invalid CgBI row filter"),
            };
            current[i] = current[i].wrapping_add(prediction);
        }
        for (pixel, p) in row.zip(current.chunks_exact(bpp)) {
            let a = if opaque {
                255
            } else {
                p.get(3).copied().unwrap_or(255)
            };
            let straight = |v: u8| {
                if a == 0 {
                    0
                } else {
                    ((u16::from(v) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8
                }
            };
            pixel.0 = [straight(p[2]), straight(p[1]), straight(p[0]), a];
        }
        std::mem::swap(&mut previous, &mut current);
    }
    ensure!(
        stream.read(&mut [0])? == 0 && stream.total_in() == compressed.len() as u64,
        "Unexpected CgBI stream size"
    );
    Ok(image)
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], body: &[u8]) -> Result<()> {
    out.extend(u32::try_from(body.len())?.to_be_bytes());
    let mut crc = Crc::default();
    crc.update(name);
    crc.update(body);
    out.extend(name);
    out.extend(body);
    out.extend(crc.sum().to_be_bytes());
    Ok(())
}

// The two IDAT chunks form one raw DEFLATE stream. A full flush at
// the row boundary lets an iDOT reader start from the second chunk.
pub fn encode(image: &RgbaImage) -> Result<Vec<u8>> {
    use flate2::{Compress, Compression, FlushCompress, Status};
    let (w, h) = image.dimensions();
    crate::assets::dimensions(w, h)?;
    let stride = 1 + 4 * w as usize;
    let mut pixels = Vec::with_capacity(stride * h as usize);
    let mut opaque = true;
    for row in image.rows() {
        pixels.push(0);
        for p in row {
            let [r, g, b, a] = p.0;
            opaque &= a == 255;
            let premul = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
            pixels.extend([premul(b), premul(g), premul(r), a]);
        }
    }
    let mut result = b"\x89PNG\r\n\x1a\n".to_vec();
    let flags = if opaque { 0x50002006u32 } else { 0x50002002 };
    chunk(&mut result, b"CgBI", &flags.to_be_bytes())?;
    let mut header = w.to_be_bytes().to_vec();
    header.extend(h.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    chunk(&mut result, b"IHDR", &header)?;
    chunk(&mut result, b"gAMA", &45455u32.to_be_bytes())?;
    chunk(&mut result, b"sRGB", &[0])?;
    let mut encoder = Compress::new(Compression::best(), false);
    let mut bytes = Vec::new();
    let mut write = |input: &[u8], flush| -> Result<usize> {
        let before = encoder.total_in();
        loop {
            let consumed = (encoder.total_in() - before) as usize;
            bytes.reserve(65536);
            let status = encoder.compress_vec(&input[consumed..], &mut bytes, flush)?;
            if status == Status::StreamEnd
                || (flush == FlushCompress::Full
                    && bytes.len() < bytes.capacity()
                    && encoder.total_in() - before == input.len() as u64)
            {
                return Ok(bytes.len());
            }
            ensure!(status != Status::BufError, "Cannot compress PNG scanlines");
        }
    };
    if w * h >= 4096 && h >= 2 {
        let first = h.div_ceil(2);
        let (top, bottom) = pixels.split_at(first as usize * stride);
        let split = write(top, FlushCompress::Full)?;
        write(bottom, FlushCompress::Finish)?;
        let offsets = [
            2,
            0,
            first,
            40,
            first,
            h - first,
            52 + u32::try_from(split)?,
        ];
        let index: Vec<_> = offsets.into_iter().flat_map(u32::to_be_bytes).collect();
        chunk(&mut result, b"iDOT", &index)?;
        chunk(&mut result, b"IDAT", &bytes[..split])?;
        chunk(&mut result, b"IDAT", &bytes[split..])?;
    } else {
        write(&pixels, FlushCompress::Finish)?;
        chunk(&mut result, b"IDAT", &bytes)?;
    }
    chunk(&mut result, b"IEND", &[])?;
    Ok(result)
}
