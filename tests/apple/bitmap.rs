#[path = "../common/bitmap.rs"]
mod decoder;
use anyhow::{Result, ensure};
use decoder::bitmap;
use std::io::{Read, Write};
fn main() -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut size = [0; 4];
        input.read_exact(&mut size)?;
        let n = u32::from_le_bytes(size) as usize;
        if n == 0 {
            return Ok(());
        }
        ensure!(n <= 1 << 29, "CSI too large");
        let mut buf = vec![0; n];
        input.read_exact(&mut buf)?;
        let pixels = bitmap(&buf)?;
        output.write_all(&(pixels.len() as u32).to_le_bytes())?;
        output.write_all(&pixels)?;
        output.flush()?;
    }
}
