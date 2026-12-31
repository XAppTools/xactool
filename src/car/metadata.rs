//! Offline platform declarations for data and color renditions.
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static TYPES: LazyLock<BTreeMap<&str, &str>> = LazyLock::new(|| {
    include_str!("types.txt")
        .lines()
        .filter(|r| !r.starts_with('#'))
        .filter_map(|line| line.split_once(' '))
        .collect()
});

pub(super) fn data_type(file: &str) -> String {
    let extension = file
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();
    if let Some(uti) = TYPES.get(extension.as_str()) {
        return (*uti).into();
    }
    // Dynamic declarations store the field "1=<extension>" in the UTI alphabet.
    let alphabet = b"abcdefghkmnpqrstuvwxyz0123456789";
    let mut result = String::from("dyn.a");
    let mut bits = 0u16;
    let mut n = 0;
    for b in b"1=".iter().copied().chain(extension.bytes()) {
        bits = bits << 8 | u16::from(b);
        n += 8;
        while n >= 5 {
            n -= 5;
            result.push(alphabet[((bits >> n) & 31) as usize] as char);
        }
    }
    if n != 0 {
        result.push(alphabet[((bits << (5 - n)) & 31) as usize] as char);
    }
    result
}

pub(super) fn system_color(
    name: &str,
    platform: &str,
    appearance: u16,
) -> Result<Option<(u32, Vec<f64>)>> {
    for line in include_str!("colors.txt")
        .lines()
        .filter(|r| !r.starts_with('#'))
    {
        let mut fields = line.split_whitespace();
        let platforms = fields.next().context("Missing color platforms")?;
        if fields.next() != Some(name) || !platforms.split('+').any(|p| p == platform) {
            continue;
        }
        let Some(value) = fields.nth(appearance as usize) else {
            continue;
        };
        let (space, channels) = value.split_once(':').context("Invalid system color")?;
        let components = channels
            .split(',')
            .map(|c| -> Result<f64> {
                Ok(if let Some(s) = c.strip_suffix('f') {
                    f64::from(s.parse::<f32>()?)
                } else if let Some(s) = c.strip_suffix("/255") {
                    s.parse::<f64>()? / 255.
                } else {
                    c.parse()?
                })
            })
            .collect::<Result<Vec<_>>>()?;
        return Ok(Some((space.parse()?, components)));
    }
    Ok(None)
}
