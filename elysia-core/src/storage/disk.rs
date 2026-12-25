use super::*;
use alloc::{format, string::String};
use std::{
    fs::{self, File, OpenOptions},
    io::{Error, ErrorKind, Result, Write},
    path::{Path, PathBuf},
};

fn bad() -> Error {
    Error::new(ErrorKind::InvalidData, "corrupt Elysia storage image")
}
fn unpack(bytes: &[u8]) -> Result<&[u8]> {
    let (items, n) = scan(bytes).map_err(|_| bad())?;
    match items.as_slice() {
        [item] if n == bytes.len() => Ok(item),
        _ => Err(bad()),
    }
}
fn number(bytes: &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))
}
fn publish(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let temp = dir.join("PENDING");
    let mut f = File::create_new(&temp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(temp, dir.join(name))?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[derive(Clone)]
struct Version {
    generation: u64,
    wal: u64,
    // Oldest first. Each compaction consumes the entire source and destination.
    runs: Vec<(u8, u64)>,
}
impl Version {
    fn commit(&self, dir: &Path) -> Result<()> {
        let mut bytes = b"ELYMAN01".to_vec();
        bytes.extend(self.generation.to_le_bytes());
        bytes.extend(self.wal.to_le_bytes());
        for &(level, id) in &self.runs {
            bytes.push(level);
            bytes.extend(id.to_le_bytes());
        }
        publish(
            dir,
            &format!("MANIFEST-{}", self.generation),
            &frame(&bytes),
        )?;
        publish(dir, "CURRENT", &frame(&self.generation.to_le_bytes()))
    }
    fn load(dir: &Path, current: &[u8]) -> Result<Self> {
        let generation = number(unpack(current)?)?;
        let raw = fs::read(dir.join(format!("MANIFEST-{generation}")))?;
        let b = unpack(&raw)?;
        if b.len() < 24 || &b[..8] != b"ELYMAN01" || number(&b[8..16])? != generation {
            return Err(bad());
        }
        let wal = number(&b[16..24])?;
        if wal == 0 || wal > generation {
            return Err(bad());
        }
        let mut runs = Vec::new();
        let mut previous = 2;
        for chunk in b[24..].chunks(9) {
            let level = chunk[0];
            let id = number(&chunk[1..])?;
            if level > previous
                || id == 0
                || id > generation
                || runs.iter().any(|&(_, other)| other == id)
            {
                return Err(bad());
            }
            previous = level;
            runs.push((level, id));
        }
        Ok(Self {
            generation,
            wal,
            runs,
        })
    }
    fn cleanup(&self, dir: &Path) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(String::from) else {
                continue;
            };
            let numeric = |s: &str| s.parse::<u64>().ok().filter(|id| format!("{id}") == s);
            let stale = name == "PENDING"
                || name
                    .strip_prefix("MANIFEST-")
                    .and_then(numeric)
                    .is_some_and(|id| id != self.generation)
                || name
                    .strip_suffix(".wal")
                    .and_then(numeric)
                    .is_some_and(|id| id != self.wal)
                || name
                    .strip_suffix(".sst")
                    .and_then(numeric)
                    .is_some_and(|id| !self.runs.iter().any(|&(_, live)| live == id));
            if stale {
                fs::remove_file(entry.path())?
            }
        }
        Ok(())
    }
}
pub struct Store {
    dir: PathBuf,
    version: Version,
    file: File,
    mem: MemTable,
    runs: Vec<Table>,
    failed: bool,
    #[cfg(test)]
    crash_at: u8,
    _lock: File,
}
impl Store {
    /// Open a dedicated database directory. Validate every live block before cleanup.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(&path)?;
        let dir = fs::canonicalize(path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("LOCK"))?;
        lock.try_lock()?;
        let version = match fs::read(dir.join("CURRENT")) {
            Ok(raw) => Version::load(&dir, &raw)?,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // First creation cannot have acknowledged any writes before CURRENT exists.
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    match entry.file_name().to_str() {
                        Some("LOCK" | "PENDING" | "MANIFEST-1") => (),
                        Some("1.wal") if entry.metadata()?.len() == 0 => (),
                        _ => return Err(bad()),
                    }
                }
                let initial = Version {
                    generation: 1,
                    wal: 1,
                    runs: vec![],
                };
                initial.cleanup(&dir)?;
                publish(&dir, "1.wal", &[])?;
                initial.commit(&dir)?;
                initial
            }
            Err(e) => return Err(e),
        };
        let mut runs = Vec::new();
        for &(_, id) in &version.runs {
            runs.push(Table::parse(&fs::read(dir.join(format!("{id}.sst")))?).map_err(|_| bad())?);
        }
        let path = dir.join(format!("{}.wal", version.wal));
        let bytes = fs::read(&path)?;
        let (rows, n) = scan(&bytes).map_err(|_| bad())?;
        let mut mem = MemTable::new();
        for row in rows {
            let (k, v) = decode(row).map_err(|_| bad())?;
            mem.insert(k, v);
        }
        let mut file = OpenOptions::new().write(true).truncate(false).open(&path)?;
        if n < bytes.len() {
            file.set_len(n as u64)?;
            file.sync_all()?
        }
        std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0))?;
        version.cleanup(&dir)?;
        Ok(Self {
            dir,
            version,
            file,
            mem,
            runs,
            failed: false,
            #[cfg(test)]
            crash_at: 0,
            _lock: lock,
        })
    }
    fn begin(&mut self) -> Result<()> {
        self.ready()?;
        self.failed = true;
        Ok(())
    }
    pub fn write(&mut self, k: u64, v: Option<u64>) -> Result<()> {
        self.begin()?;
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
    /// Half-open key interval in ascending order.
    pub fn range(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        if start >= end {
            return vec![];
        }
        let mut map = MemTable::new();
        for rows in self
            .runs
            .iter()
            .map(|t| &t.rows)
            .chain(core::iter::once(&self.mem))
        {
            map.extend(rows.range(start..end).map(|(&k, &v)| (k, v)));
        }
        map.into_iter()
            .filter_map(|(k, v)| v.map(|x| (k, x)))
            .collect()
    }
    pub fn flush(&mut self) -> Result<()> {
        if self.mem.is_empty() {
            return self.ready();
        }
        self.install(0, self.runs.len(), Table::new(self.mem.clone()))
    }
    fn ready(&self) -> Result<()> {
        if self.failed {
            Err(Error::other("reopen after storage failure"))
        } else {
            Ok(())
        }
    }
    /// Advance one level. Only a merge covering every older run may elide deletes.
    pub fn compact(&mut self) -> Result<()> {
        self.ready()?;
        let Some(&(source, _)) = self.version.runs.last() else {
            return Ok(());
        };
        if source == 2 {
            return Ok(());
        }
        let target = source + 1;
        let keep = self
            .version
            .runs
            .partition_point(|&(level, _)| level > target);
        let mut merged = Table::compact(&self.runs[keep..]);
        if target == 2 {
            merged.rows.retain(|_, v| v.is_some());
            merged = Table::new(merged.rows);
        }
        self.install(target, keep, merged)
    }
    fn install(&mut self, level: u8, keep: usize, table: Table) -> Result<()> {
        self.begin()?;
        let mut next = self.version.clone();
        let id = next.generation.checked_add(1).ok_or_else(bad)?;
        next.generation = id;
        next.runs.truncate(keep);
        next.runs.push((level, id));
        publish(&self.dir, &format!("{id}.sst"), &table.encode())?;
        // Stage an empty WAL first. CURRENT switches the active WAL and runs together.
        if level == 0 {
            next.wal = id;
            publish(&self.dir, &format!("{id}.wal"), &[])?;
        }
        #[cfg(test)]
        if self.crash_at == 1 {
            return Err(Error::other("before commit"));
        }
        next.commit(&self.dir)?;
        #[cfg(test)]
        if self.crash_at == 2 {
            return Err(Error::other("after commit"));
        }
        if level == 0 {
            self.file = OpenOptions::new()
                .append(true)
                .open(self.dir.join(format!("{id}.wal")))?;
            self.mem.clear();
        }
        self.runs.truncate(keep);
        self.runs.push(table);
        self.version = next;
        self.version.cleanup(&self.dir)?;
        self.failed = false;
        Ok(())
    }
}

impl Store {
    pub(crate) fn snapshot_sync(&mut self, bytes: &[u8]) -> Result<()> {
        self.begin()?;
        publish(&self.dir, "SYNC", &frame(bytes))?;
        self.failed = false;
        Ok(())
    }
    pub(crate) fn load_sync(&self) -> Result<Option<Vec<u8>>> {
        match fs::read(self.dir.join("SYNC")) {
            Ok(raw) => Ok(Some(unpack(&raw)?.to_vec())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("elysia-{}-{name}", std::process::id()))
    }
    #[test]
    fn interrupted_install() {
        for stage in [1, 2] {
            let dir = directory(&format!("interrupt-{stage}"));
            let mut store = Store::open(&dir).unwrap();
            assert!(Store::open(&dir).is_err());
            store.write(3, Some(5)).unwrap();
            store.crash_at = stage;
            assert!(store.flush().is_err());
            assert!(store.write(1, None).is_err());
            drop(store);
            assert!(dir.join("2.sst").exists() && dir.join("1.wal").exists());
            if stage == 2 {
                fs::write(dir.join("1.wal"), record(3, None)).unwrap();
            }
            for _ in 0..2 {
                let store = Store::open(&dir).unwrap();
                assert_eq!(store.get(3), Some(5));
                assert_eq!(store.mem.is_empty(), stage == 2);
                assert_eq!(dir.join("2.sst").exists(), stage == 2);
                assert_eq!(dir.join("1.wal").exists(), stage == 1);
                assert_eq!(dir.join("2.wal").exists(), stage == 2);
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
    #[test]
    fn corruption() {
        let dir = directory("corruption");
        let mut store = Store::open(&dir).unwrap();
        store.write(7, Some(8)).unwrap();
        store.flush().unwrap();
        drop(store);
        for name in ["2.sst", "MANIFEST-2", "CURRENT"] {
            let path = dir.join(name);
            let original = fs::read(&path).unwrap();
            let mut bytes = original.clone();
            bytes[9] ^= 1;
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                Store::open(&dir).err().unwrap().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            fs::write(path, original).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn levels() {
        let dir = directory("levels");
        let mut s = Store::open(&dir).unwrap();
        for k in 0..130 {
            s.write(k, Some(k)).unwrap();
        }
        s.flush().unwrap();
        s.compact().unwrap();
        s.compact().unwrap();
        s.write(64, None).unwrap();
        s.write(65, Some(9)).unwrap();
        s.flush().unwrap();
        s.compact().unwrap();
        assert_eq!(s.runs[1].lookup(64), Some(None));
        s.write(65, Some(10)).unwrap();
        s.flush().unwrap();
        s.write(66, None).unwrap();
        let expected = vec![(63, 63), (65, 10), (67, 67)];
        for _ in 0..3 {
            assert_eq!(s.range(63, 68), expected);
            assert_eq!(s.get(64), None);
            drop(s);
            s = Store::open(&dir).unwrap();
            assert_eq!(s.range(63, 68), expected);
            s.compact().unwrap();
        }
        assert_eq!(s.runs[0].lookup(64), None);
        assert_eq!(s.get(129), Some(129));
        drop(s);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_compaction() {
        for stage in [1, 2] {
            let dir = directory(&format!("compact-{stage}"));
            let mut s = Store::open(&dir).unwrap();
            s.write(1, Some(2)).unwrap();
            s.flush().unwrap();
            s.write(2, Some(3)).unwrap();
            s.crash_at = stage;
            assert!(s.compact().is_err());
            drop(s);
            let s = Store::open(&dir).unwrap();
            assert_eq!(s.range(0, 3), vec![(1, 2), (2, 3)]);
            assert_eq!(s.version.wal, 2);
            assert_eq!(dir.join("2.sst").exists(), stage == 1);
            assert_eq!(dir.join("3.sst").exists(), stage == 2);
            drop(s);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
