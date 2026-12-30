//! Read only the primary item's properties. Preserve the compressed HEIF data.
use anyhow::{Context, Result, ensure};
use std::io::Read;

fn number(data: &mut &[u8], size: usize) -> Result<u32> {
    let mut n = [0; 4];
    data.read_exact(&mut n[4 - size..])?;
    Ok(u32::from_be_bytes(n))
}
type Boxes<'a> = Vec<([u8; 4], &'a [u8])>;
fn boxes(mut data: &[u8]) -> Result<Boxes<'_>> {
    let mut result = vec![];
    while !data.is_empty() {
        let initial = data.len();
        let size = number(&mut data, 4)?;
        let mut tag = [0; 4];
        data.read_exact(&mut tag)?;
        let size = match size {
            0 => initial,
            1 => {
                let mut wide = [0; 8];
                data.read_exact(&mut wide)?;
                usize::try_from(u64::from_be_bytes(wide))?
            }
            n => n as usize,
        };
        let body = size
            .checked_sub(initial - data.len())
            .context("Invalid HEIF box length")?;
        result.push((tag, data.split_off(..body).context("Truncated HEIF box")?));
    }
    Ok(result)
}
fn get<'a>(list: &Boxes<'a>, tag: &[u8; 4]) -> Result<&'a [u8]> {
    list.iter()
        .find(|(t, _)| t == tag)
        .map(|p| p.1)
        .with_context(|| format!("Missing HEIF {}", String::from_utf8_lossy(tag)))
}
pub fn info(bytes: &[u8]) -> Result<(u32, u32, u32)> {
    let top = boxes(bytes)?;
    get(&top, b"ftyp")?;
    let meta = boxes(get(&top, b"meta")?.get(4..).context("Truncated meta")?)?;
    let mut pitm = get(&meta, b"pitm")?;
    let version = number(&mut pitm, 4)? >> 24;
    let primary = number(&mut pitm, if version == 0 { 2 } else { 4 })?;
    let props = boxes(get(&meta, b"iprp")?)?;
    let items = boxes(get(&props, b"ipco")?)?;
    let mut dims = None;
    // EXIF orientations indexed by the current orientation minus one.
    let mut exif = 1usize;
    for (_, mut data) in props.into_iter().filter(|p| &p.0 == b"ipma") {
        let flags = number(&mut data, 4)?;
        let wide = flags & 1 != 0;
        for _ in 0..number(&mut data, 4)? {
            let id = number(&mut data, if flags >> 24 == 0 { 2 } else { 4 })?;
            for _ in 0..number(&mut data, 1)? {
                let index =
                    number(&mut data, if wide { 2 } else { 1 })? & if wide { 32767 } else { 127 };
                if id != primary || index == 0 {
                    continue;
                }
                let &(tag, mut body) = items
                    .get(index as usize - 1)
                    .context("Invalid HEIF property")?;
                match &tag {
                    b"ispe" => {
                        number(&mut body, 4)?;
                        let w = number(&mut body, 4)?;
                        let h = number(&mut body, 4)?;
                        ensure!(w > 0 && h > 0, "Invalid HEIF dimensions");
                        dims = Some((w, h));
                    }
                    b"irot" => {
                        for _ in 0..(number(&mut body, 1)? & 3) {
                            exif = [8, 5, 6, 7, 4, 1, 2, 3][exif - 1];
                        }
                    }
                    b"imir" => {
                        exif = if number(&mut body, 1)? & 1 == 1 {
                            [2, 1, 4, 3, 6, 5, 8, 7]
                        } else {
                            [4, 3, 2, 1, 8, 7, 6, 5]
                        }[exif - 1]
                    }
                    _ => {}
                }
            }
        }
    }
    let (w, h) = dims.context("Missing HEIF primary dimensions")?;
    Ok((w, h, exif as u32))
}
