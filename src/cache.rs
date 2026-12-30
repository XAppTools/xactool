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
        let mut digest = Sha256::new();
        digest.update(self.compiler);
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
        digest.update((options.len() as u64).to_le_bytes());
        digest.update(options);
        digest.update(data);
        let key = digest.finalize();
        let mut name = String::with_capacity(68);
        for b in &key {
            use std::fmt::Write;
            write!(name, "{b:02x}")?;
        }
        name.push_str(".csi");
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
                if (216..=512 * 1024 * 1024).contains(&size) {
                    let mut expected = [0; 32];
                    file.read_exact(&mut expected)?;
                    let mut bytes = Vec::with_capacity(size as usize - 32);
                    file.take(size - 32).read_to_end(&mut bytes)?;
                    if bytes.starts_with(b"ISTC") && checksum(&bytes)[..] == expected {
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
