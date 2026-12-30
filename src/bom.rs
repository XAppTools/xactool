//! CoreUI uses a big-endian BOM container around little-endian records.
use anyhow::{Result, ensure};

pub struct Store {
    bytes: Vec<u8>,
    blocks: Vec<(u32, u32)>,
    names: Vec<(&'static str, u32)>,
}

impl Store {
    pub fn new() -> Self {
        Self {
            bytes: vec![0; 512],
            blocks: vec![(0, 0)],
            names: vec![],
        }
    }
    fn block(&mut self, data: &[u8]) -> Result<u32> {
        let id = self.blocks.len().try_into()?;
        self.blocks
            .push((self.bytes.len().try_into()?, data.len().try_into()?));
        self.bytes.extend_from_slice(data);
        Ok(id)
    }
    pub fn named(&mut self, name: &'static str, data: &[u8]) -> Result<()> {
        let id = self.block(data)?;
        self.names.push((name, id));
        Ok(())
    }
    pub fn tree(&mut self, name: &'static str, mut records: Vec<(Vec<u8>, Vec<u8>)>) -> Result<()> {
        records.sort_by(|a, b| a.0.cmp(&b.0));
        let width = records
            .first()
            .map(|r| r.0.len())
            .filter(|&w| records.iter().all(|r| r.0.len() == w));
        let mut pairs = Vec::with_capacity(records.len());
        for (key, value) in records {
            pairs.push((self.block(&value)?, self.block(&key)?));
        }
        self.pages(
            name,
            pairs,
            width.map(u32::try_from).transpose()?.unwrap_or(u32::MAX),
        )
    }
    pub fn bitmap(&mut self, records: Vec<(u32, Vec<u8>)>) -> Result<()> {
        let mut pairs = vec![];
        for (key, value) in records {
            pairs.push((self.block(&value)?, key));
        }
        if !pairs.is_empty() {
            self.pages("BITMAPKEYS", pairs, 0)?;
        }
        Ok(())
    }
    // A branch stores the maximum key of each child except its rightmost
    // child. Only leaves participate in the doubly linked list.
    fn pages(&mut self, name: &'static str, mut level: Vec<(u32, u32)>, width: u32) -> Result<()> {
        let inline = width == 0;
        let size: usize = if inline { 1024 } else { 4096 };
        let capacity = size / 16;
        let count = u32::try_from(level.len())?;
        let mut leaf = true;
        let mut page = Vec::new();
        let root = loop {
            let first = u32::try_from(self.blocks.len())?;
            let n = level.len().div_ceil(capacity).max(1);
            let mut parents = Vec::with_capacity(n);
            for i in 0..n {
                let id = first
                    .checked_add(i.try_into()?)
                    .ok_or_else(|| anyhow::anyhow!("BOM index overflow"))?;
                let entries = &level[i * capacity..level.len().min((i + 1) * capacity)];
                let (entries, right) = match entries.split_last() {
                    Some((last, rest)) if !leaf => (rest, last.0),
                    _ => (entries, 0),
                };
                page.clear();
                page.extend(u16::from(leaf).to_be_bytes());
                page.extend(u16::try_from(entries.len())?.to_be_bytes());
                page.extend(if leaf && i + 1 < n { id + 1 } else { 0 }.to_be_bytes());
                page.extend(if leaf && i > 0 { id - 1 } else { 0 }.to_be_bytes());
                for &(value, key) in entries {
                    page.extend(value.to_be_bytes());
                    page.extend(key.to_be_bytes());
                }
                page.extend(right.to_be_bytes());
                let mut len = size;
                if !inline && width != u32::MAX {
                    for &(_, key) in entries {
                        let (offset, w) = self.blocks[key as usize];
                        page.extend_from_slice(&self.bytes[offset as usize..][..w as usize]);
                        len += w as usize;
                    }
                }
                page.resize(len, 0);
                self.block(&page)?;
                if n > 1 {
                    parents.push((id, level[((i + 1) * capacity).min(level.len()) - 1].1));
                }
            }
            if n == 1 {
                break first;
            }
            level = parents;
            leaf = false;
        };
        let mut header = b"tree".to_vec();
        for n in [1, root, size as u32, count] {
            header.extend(n.to_be_bytes());
        }
        header.push(inline.into());
        header.extend(width.to_be_bytes());
        header.extend([0; 4]);
        self.named(name, &header)
    }
    pub fn finish(mut self) -> Result<Vec<u8>> {
        let count = u32::try_from(self.blocks.len())?;
        let index = u32::try_from(self.bytes.len())?;
        self.bytes.extend(count.to_be_bytes());
        for (offset, len) in self.blocks {
            self.bytes.extend(offset.to_be_bytes());
            self.bytes.extend(len.to_be_bytes());
        }
        let vars = u32::try_from(self.bytes.len())?;
        self.bytes.extend((self.names.len() as u32).to_be_bytes());
        for (name, id) in self.names {
            self.bytes.extend(id.to_be_bytes());
            self.bytes.push(name.len() as u8);
            self.bytes.extend(name.as_bytes());
        }
        ensure!(
            self.bytes.len() <= u32::MAX as usize,
            "Catalog exceeds BOM size limit"
        );
        self.bytes[..8].copy_from_slice(b"BOMStore");
        let end = self.bytes.len() as u32;
        for (dst, n) in self.bytes[8..].as_chunks_mut::<4>().0.iter_mut().zip([
            1,
            count,
            index,
            vars - index,
            vars,
            end - vars,
        ]) {
            dst.copy_from_slice(&n.to_be_bytes());
        }
        Ok(self.bytes)
    }
}
