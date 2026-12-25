use crate::{
    raft::{Entry, Node, Packet, Role},
    storage::{frame, scan},
    sync::Replica,
};
use alloc::{collections::BTreeMap, vec::Vec};
pub struct Sim {
    nodes: Vec<Option<Node>>,
    wal: Vec<Vec<u8>>,
    last_len: Vec<usize>,
    queue: Vec<Packet>,
    seed: u64,
    pub partition: u32,
    pub drop_percent: u32,
    pub reorder: bool,
    pub devices: [Replica; 2],
    leaders: BTreeMap<u64, usize>,
    history: Vec<Entry>,
}
impl Sim {
    pub fn new(n: usize, seed: u64) -> Self {
        let nodes: Vec<_> = (0..n).map(|i| Some(Node::new(i, n))).collect();
        let wal: Vec<Vec<u8>> = nodes
            .iter()
            .map(|x| frame(&x.as_ref().unwrap().checkpoint()))
            .collect();
        Self {
            nodes,
            last_len: wal.iter().map(Vec::len).collect(),
            wal,
            queue: vec![],
            seed,
            partition: 0,
            drop_percent: 0,
            reorder: false,
            devices: [Replica::new(0), Replica::new(1)],
            leaders: BTreeMap::new(),
            history: vec![],
        }
    }
    pub fn node(&self, i: usize) -> Option<&Node> {
        self.nodes[i].as_ref()
    }
    pub fn kill(&mut self, i: usize) {
        self.nodes[i] = None
    }
    pub fn restart(&mut self, i: usize) {
        let (rows, _) = scan(&self.wal[i]).unwrap();
        self.nodes[i] = Some(Node::restore(i, self.nodes.len(), rows.last().unwrap()))
    }
    pub fn propose(&mut self, i: usize, v: u64) -> Option<usize> {
        let index = self.nodes[i].as_mut()?.propose(v)?;
        self.persist(i);
        Some(index)
    }
    fn persist(&mut self, i: usize) {
        let node = self.node(i).unwrap();
        let bytes = frame(&node.checkpoint());
        if self.last_len[i] != bytes.len() || !self.wal[i].ends_with(&bytes) {
            self.last_len[i] = bytes.len();
            self.wal[i].extend(bytes)
        }
    }
    fn random(&mut self) -> u32 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.seed >> 32) as u32
    }
    pub fn sync(&mut self, now: u64) {
        let [a, b] = &mut self.devices;
        let x = a.delta(&b.digest());
        let y = b.delta(&a.digest());
        a.merge(now, y);
        b.merge(now, x);
        assert_eq!(a.rows(), b.rows())
    }
    pub fn tick(&mut self) {
        for i in 0..self.nodes.len() {
            if let Some(node) = &mut self.nodes[i] {
                self.queue.extend(node.tick());
                self.persist(i)
            }
        }
        let mut batch = core::mem::take(&mut self.queue);
        while !batch.is_empty() {
            let j = if self.reorder {
                self.random() as usize % batch.len()
            } else {
                batch.len() - 1
            };
            let p = batch.swap_remove(j);
            let i = p.to;
            if ((self.partition >> i) ^ (self.partition >> p.from)) & 1 != 0
                || self.random() % 100 < self.drop_percent
            {
                continue;
            }
            if let Some(node) = &mut self.nodes[i] {
                self.queue.extend(node.receive(p));
                self.persist(i);
            }
        }
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(n) = node {
                if n.role() == Role::Leader {
                    assert_eq!(*self.leaders.entry(n.term()).or_insert(i), i)
                }
                let log = n.committed();
                assert!(self.history.starts_with(log) || log.starts_with(&self.history));
                if log.len() > self.history.len() {
                    self.history = log.to_vec()
                }
            }
        }
    }
    pub fn history(&self) -> &[Entry] {
        &self.history
    }
}
