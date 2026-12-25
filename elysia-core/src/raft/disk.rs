use super::*;
use std::{
    fs::{self, File},
    io::{Error, ErrorKind, Result, Write},
    path::{Path, PathBuf},
};

/// One exclusive writer per directory. Reopen after any write error.
pub struct Durable {
    dir: PathBuf,
    node: Node,
    failed: bool,
}
impl Durable {
    pub fn open(dir: impl AsRef<Path>, id: usize, n: usize) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let mut this = Self {
            dir,
            node: Node::new(id, n),
            failed: false,
        };
        match fs::read(this.dir.join("RAFT")) {
            Ok(b) => {
                let bad = || Error::new(ErrorKind::InvalidData, "invalid Raft image");
                if b.len() < 74
                    || b[32..34] != [id as u8, n as u8]
                    || blake3::hash(&b[32..]).as_bytes() != &b[..32]
                {
                    return Err(bad());
                }
                this.node = Node::restore(id, n, &b[34..]);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => this.save(&this.node)?,
            Err(e) => return Err(e),
        }
        Ok(this)
    }
    fn save(&self, node: &Node) -> Result<()> {
        let mut payload = vec![node.id as u8, node.n as u8];
        payload.extend(node.checkpoint());
        let temp = self.dir.join("RAFT.tmp");
        let mut file = File::create(&temp)?;
        file.write_all(blake3::hash(&payload).as_bytes())?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, self.dir.join("RAFT"))?;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
    fn apply<T>(&mut self, action: impl FnOnce(&mut Node) -> T) -> Result<T> {
        if self.failed {
            return Err(Error::other("reopen Raft after failed write"));
        }
        let mut next = self.node.clone();
        let out = action(&mut next);
        let old = &self.node;
        if next.term != old.term
            || next.vote != old.vote
            || next.commit != old.commit
            || next.snapshot.index != old.snapshot.index
            || next.history != old.history
        {
            self.failed = true;
            self.save(&next)?;
            self.failed = false;
        }
        self.node = next;
        Ok(out)
    }
    pub fn node(&self) -> &Node {
        &self.node
    }
    pub fn tick(&mut self) -> Result<Vec<Packet>> {
        self.apply(Node::tick)
    }
    pub fn receive(&mut self, p: Packet) -> Result<Vec<Packet>> {
        self.apply(|n| n.receive(p))
    }
    pub fn propose(&mut self, v: u64) -> Result<Option<usize>> {
        self.apply(|n| n.propose(v))
    }
    pub fn compact(&mut self) -> Result<()> {
        self.apply(Node::compact)
    }
}
