//! Content-addressed CSI records. Never store catalog-local IDs or BOM keys.
use crate::car::Traits;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

pub struct Cache {
    dir: PathBuf,
    compiler: [u8; 32],
}

impl Cache {
    pub fn new(output: &Path) -> Result<Self> {
        let output = std::path::absolute(output)?;
        let dir = output
            .parent()
            .context("Specify an output directory below the filesystem root")?
            .join(".xactool-cache");
        ensure!(
            dir != output,
            "Choose an output directory other than .xactool-cache"
        );
        let mut exe = fs::File::open(std::env::current_exe()?)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 65536];
        loop {
            let n = exe.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        Ok(Self {
            dir,
            compiler: hash.finalize().into(),
        })
    }

    pub fn raster(
        &self,
        file: &str,
        data: &[u8],
        traits: Traits,
        encoding: (Option<&str>, u16),
        resizing: Option<&serde_json::Value>,
        insets: Option<&serde_json::Value>,
        compile: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let options = serde_json::to_vec(&(
            file,
            traits.scale,
            encoding,
            traits.intent as u32,
            traits.keeps_vector,
            traits.mirror,
            traits.gamut,
            traits.space,
            traits.astc.map(|f| f as u8),
            resizing,
            insets,
        ))?;
        self.cached(data, &options, "csi", b"ISTC", 184, compile)
    }

    pub fn decoded(&self, data: &[u8], ext: &str) -> Result<(image::RgbaImage, u32)> {
        let bytes = self.cached(data, ext.as_bytes(), "rgba", b"RGBA", 20, || {
            let (image, orientation) = crate::assets::shared_raster(data, ext)?;
            let mut raw = b"RGBA".to_vec();
            for v in [image.width(), image.height(), orientation] {
                raw.extend(v.to_le_bytes());
            }
            raw.extend(image.as_raw());
            Ok(raw)
        })?;
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let img = image::RgbaImage::from_raw(word(4), word(8), bytes[16..].to_vec())
            .context("Damaged raster cache dimensions")?;
        Ok((img, word(12)))
    }

    fn cached(
        &self,
        data: &[u8],
        options: &[u8],
        suffix: &str,
        magic: &[u8],
        minimum: u64,
        compile: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let mut digest = Sha256::new();
        digest.update(self.compiler);
        digest.update(magic);
        digest.update((options.len() as u64).to_le_bytes());
        digest.update(options);
        digest.update(data);
        let key = digest.finalize();
        let mut name = String::with_capacity(68);
        for b in &key {
            use std::fmt::Write;
            write!(name, "{b:02x}")?;
        }
        name.push('.');
        name.push_str(suffix);
        let path = self.dir.join(name);
        crate::check_output(&path, None)?;
        let checksum = |bytes: &[u8]| {
            Sha256::new()
                .chain_update(key)
                .chain_update(bytes)
                .finalize()
        };
        match fs::File::open(&path) {
            Ok(mut file) => {
                let size = file.metadata()?.len();
                if (minimum + 32..=512 * 1024 * 1024).contains(&size) {
                    let mut expected = [0; 32];
                    file.read_exact(&mut expected)?;
                    let mut bytes = Vec::with_capacity(size as usize - 32);
                    file.take(size - 32).read_to_end(&mut bytes)?;
                    if bytes.len() as u64 + 32 == size
                        && bytes.starts_with(magic)
                        && checksum(&bytes)[..] == expected
                    {
                        return Ok(bytes);
                    }
                }
                eprintln!(
                    "warning: rebuilding damaged raster cache entry {}",
                    path.display()
                );
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let bytes = compile()?;
        fs::create_dir_all(&self.dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&checksum(&bytes))?;
        tmp.write_all(&bytes)?;
        tmp.persist(&path)?;
        Ok(bytes)
    }
}
