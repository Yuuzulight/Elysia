//! Each frame has a protected length and a separately checksummed payload.
use alloc::{collections::BTreeMap, vec::Vec};
pub fn crc(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ ((0u32.wrapping_sub(c & 1)) & 0xedb88320)
        }
    }
    !c
}
pub fn frame(data: &[u8]) -> Vec<u8> {
    let len = u32::try_from(data.len()).unwrap().to_le_bytes();
    [
        &len[..],
        &crc(&len).to_le_bytes(),
        data,
        &crc(data).to_le_bytes(),
    ]
    .concat()
}
#[derive(Debug, PartialEq)]
pub struct Corrupt;
fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}
/// Return validated records and the safe truncation boundary. Fail closed on checksum errors.
pub fn scan(mut b: &[u8]) -> Result<(Vec<&[u8]>, usize), Corrupt> {
    let mut rows = Vec::new();
    let mut end = 0;
    while b.len() >= 8 {
        if crc(&b[..4]) != word(&b[4..]) {
            return Err(Corrupt);
        }
        let n = word(b) as usize;
        if b.len() - 8 < n || b.len() - 8 - n < 4 {
            break;
        }
        let row = &b[8..8 + n];
        if crc(row) != word(&b[8 + n..]) {
            return Err(Corrupt);
        }
        rows.push(row);
        end += 12 + n;
        b = &b[12 + n..];
    }
    Ok((rows, end))
}
type MemTable = BTreeMap<u64, Option<u64>>;
fn record(k: u64, v: Option<u64>) -> Vec<u8> {
    let mut r = k.to_le_bytes().to_vec();
    if let Some(x) = v {
        r.extend(x.to_le_bytes())
    }
    frame(&r)
}
fn decode(r: &[u8]) -> Result<(u64, Option<u64>), Corrupt> {
    if !matches!(r.len(), 8 | 16) {
        return Err(Corrupt);
    }
    Ok((
        u64::from_le_bytes(r[..8].try_into().unwrap()),
        (r.len() == 16).then(|| u64::from_le_bytes(r[8..].try_into().unwrap())),
    ))
}
fn bits(k: u64) -> u128 {
    let h = crc(&k.to_le_bytes());
    (1 << (h % 128)) | (1 << ((h >> 8) % 128))
}
#[derive(Default)]
pub struct Table {
    rows: MemTable,
    bloom: u128,
}
impl Table {
    fn new(rows: MemTable) -> Self {
        Self {
            bloom: rows.keys().fold(0, |a, &k| a | bits(k)),
            rows,
        }
    }
    pub fn lookup(&self, k: u64) -> Option<Option<u64>> {
        if self.bloom & bits(k) != bits(k) {
            None
        } else {
            self.rows.get(&k).copied()
        }
    }
    pub fn encode(&self) -> Vec<u8> {
        frame(
            &self
                .rows
                .iter()
                .flat_map(|(&k, &v)| record(k, v))
                .collect::<Vec<_>>(),
        )
    }
    pub fn parse(bytes: &[u8]) -> Result<Self, Corrupt> {
        let (outer, n) = scan(bytes)?;
        if outer.len() != 1 || n != bytes.len() {
            return Err(Corrupt);
        }
        let (rows, n) = scan(outer[0])?;
        if n != outer[0].len() {
            return Err(Corrupt);
        }
        let mut map = MemTable::new();
        for row in rows {
            let (k, v) = decode(row)?;
            if map.last_key_value().is_some_and(|(&last, _)| last >= k) {
                return Err(Corrupt);
            }
            map.insert(k, v);
        }
        Ok(Self::new(map))
    }
    /// Oldest first. Retain deletion markers.
    pub fn compact(tables: &[Self]) -> Self {
        let mut m = MemTable::new();
        for t in tables {
            m.extend(t.rows.iter().map(|(&k, &v)| (k, v)))
        }
        Self::new(m)
    }
}
#[cfg(feature = "std")]
mod disk {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        io::{Error, ErrorKind, Read, Result, Write},
        path::Path,
    };
    pub struct Store {
        file: File,
        mem: MemTable,
        runs: Vec<Table>,
        failed: bool,
    }
    impl Store {
        /// Single writer. The WAL remains authoritative across flushes.
        pub fn open(path: impl AsRef<Path>) -> Result<Self> {
            let mut file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(path)?;
            file.try_lock()?;
            let mut b = Vec::new();
            file.read_to_end(&mut b)?;
            let bad = |_| Error::from(ErrorKind::InvalidData);
            let (rows, n) = scan(&b).map_err(bad)?;
            let mut mem = MemTable::new();
            for r in rows {
                let (k, v) = decode(r).map_err(bad)?;
                mem.insert(k, v);
            }
            if n < b.len() {
                file.set_len(n as u64)?;
                file.sync_all()?
            }
            std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0))?;
            Ok(Self {
                file,
                mem,
                runs: Vec::new(),
                failed: false,
            })
        }
        pub fn write(&mut self, k: u64, v: Option<u64>) -> Result<()> {
            if self.failed {
                return Err(Error::other("reopen after failed append"));
            }
            self.failed = true;
            self.file.write_all(&record(k, v))?;
            self.file.sync_all()?;
            self.mem.insert(k, v);
            self.failed = false;
            Ok(())
        }
        pub fn get(&self, k: u64) -> Option<u64> {
            self.mem
                .get(&k)
                .copied()
                .or_else(|| self.runs.iter().rev().find_map(|t| t.lookup(k)))
                .flatten()
        }
        pub fn flush(&mut self) {
            self.runs.push(Table::new(core::mem::take(&mut self.mem)))
        }
        pub fn compact(&mut self) {
            self.runs = vec![Table::compact(&self.runs)]
        }
    }
}
#[cfg(feature = "std")]
pub use disk::Store;
#[test]
fn table_roundtrip() {
    assert_eq!(crc(b"123456789"), 0xcbf43926);
    let a = Table::new([(4, Some(9))].into());
    let b = Table::new([(4, None), (7, Some(8))].into());
    let bytes = Table::compact(&[a, b]).encode();
    let t = Table::parse(&bytes).unwrap();
    assert_eq!(t.lookup(4), Some(None));
    assert_eq!(t.lookup(7), Some(Some(8)));
    assert_eq!(t.encode(), bytes);
    assert!(Table::parse(&bytes[1..]).is_err());
}
