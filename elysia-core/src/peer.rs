//! One bidirectional reconciliation per TCP connection.
use crate::{
    storage::{crc, Store},
    sync::{Clock, Edit},
};
use alloc::{collections::BTreeMap, vec::Vec};
use std::{
    io::{Error, ErrorKind, Read, Result, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

type Rows = BTreeMap<u64, Edit>;
type Secret = Option<[u8; 32]>;
const MAX: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
const HELLO: u8 = 1;
const SUMMARY: u8 = 2;
const REQUEST: u8 = 3;
const BATCH: u8 = 4;
const ACK: u8 = 5;
fn bad() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid Elysia sync message")
}
fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(bad())
    }
}

fn send(w: &mut impl Write, key: &Secret, kind: u8, data: &[u8]) -> Result<()> {
    require(data.len() <= MAX)?;
    let mut b = b"ELYS\x01".to_vec();
    b.extend([kind, key.is_some() as u8]);
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    b.extend(crc(&b).to_le_bytes());
    if let Some(k) = key {
        b.extend(blake3::keyed_hash(k, &b).as_bytes())
    }
    w.write_all(&b)
}
fn recv(r: &mut impl Read, key: &Secret, kind: u8) -> Result<Vec<u8>> {
    let mut h = [0; 11];
    r.read_exact(&mut h)?;
    require(&h[..5] == b"ELYS\x01" && h[5] == kind && h[6] == key.is_some() as u8)?;
    let n = u32::from_le_bytes(h[7..].try_into().unwrap()) as usize;
    require(n <= MAX)?;
    let mut b = h.to_vec();
    b.resize(15 + n, 0);
    r.read_exact(&mut b[11..])?;
    require(b[n + 11..] == crc(&b[..n + 11]).to_le_bytes())?;
    if let Some(k) = key {
        let mut tag = [0; 32];
        r.read_exact(&mut tag)?;
        require(blake3::keyed_hash(k, &b) == blake3::Hash::from(tag))?
    }
    Ok(b[11..11 + n].to_vec())
}

fn word(r: &mut &[u8]) -> Result<u64> {
    let mut v = [0; 8];
    r.read_exact(&mut v)?;
    Ok(u64::from_le_bytes(v))
}
fn encode(rows: &Rows, summary: bool) -> Vec<u8> {
    let mut b = Vec::new();
    for (&k, e) in rows {
        for x in [k, e.clock.0, e.clock.1, e.device] {
            b.extend(x.to_le_bytes())
        }
        if !summary {
            b.push(e.deleted as u8);
            b.extend(e.value.to_le_bytes())
        }
    }
    b
}
fn decode(mut b: &[u8], summary: bool) -> Result<Rows> {
    let mut rows = Rows::new();
    while !b.is_empty() {
        let k = word(&mut b)?;
        let clock = Clock(word(&mut b)?, word(&mut b)?);
        let device = word(&mut b)?;
        let (deleted, value) = if summary {
            (false, 0)
        } else {
            let mut flag = [0];
            b.read_exact(&mut flag)?;
            require(flag[0] <= 1)?;
            (flag[0] == 1, word(&mut b)?)
        };
        require(
            rows.insert(
                k,
                Edit {
                    clock,
                    device,
                    deleted,
                    value,
                },
            )
            .is_none(),
        )?;
    }
    Ok(rows)
}
/// Exclusive owner of a Store and its durable version metadata.
pub struct Peer {
    store: Store,
    id: u64,
    rows: Rows,
    key: Secret,
    failed: bool,
}
impl Peer {
    /// Live rows in ascending key order, including the maximum key.
    pub fn live(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.rows
            .iter()
            .filter_map(|(&k, e)| (!e.deleted).then_some((k, e.value)))
    }
    pub fn needs_reopen(&self) -> bool {
        self.failed
    }
    pub fn open(path: impl AsRef<Path>, id: u64, key: Secret) -> Result<Self> {
        let store = Store::open(path)?;
        let mut p = Self {
            store,
            id,
            key,
            rows: Rows::new(),
            failed: false,
        };
        if let Some(raw) = p.store.load_sync()? {
            let mut b = raw.as_slice();
            require(word(&mut b)? == id)?;
            p.rows = decode(b, false)?;
            // Metadata commits first. Repair any interrupted materialization.
            for (&k, e) in &p.rows {
                let v = (!e.deleted).then_some(e.value);
                if p.store.get(k) != v {
                    p.store.write(k, v)?
                }
            }
        } else {
            let mut initial = Rows::new();
            for (k, value) in p
                .store
                .range(0, u64::MAX)
                .into_iter()
                .chain(p.store.get(u64::MAX).map(|v| (u64::MAX, v)))
            {
                initial.insert(
                    k,
                    Edit {
                        clock: Clock(0, 0),
                        device: id,
                        deleted: false,
                        value,
                    },
                );
            }
            p.commit(initial)?;
        }
        Ok(p)
    }
    pub fn get(&self, k: u64) -> Option<u64> {
        self.store.get(k)
    }
    pub fn write(&mut self, now_ms: u64, k: u64, v: Option<u64>) -> Result<()> {
        let mut clock = self
            .rows
            .values()
            .map(|e| e.clock)
            .max()
            .unwrap_or_default();
        require(clock.1 != u64::MAX || now_ms > clock.0)?;
        clock.tick(now_ms, Clock::default());
        self.commit(Rows::from([(
            k,
            Edit {
                clock,
                device: self.id,
                deleted: v.is_none(),
                value: v.unwrap_or_default(),
            },
        )]))
    }
    fn commit(&mut self, changes: Rows) -> Result<()> {
        require(!self.failed)?;
        let mut next = self.rows.clone();
        next.extend(&changes);
        require(next.len() <= MAX / 41)?;
        let mut raw = self.id.to_le_bytes().to_vec();
        raw.extend(encode(&next, false));
        self.failed = true;
        self.store.snapshot_sync(&raw)?;
        for (k, e) in changes {
            self.store.write(k, (!e.deleted).then_some(e.value))?
        }
        self.rows = next;
        self.failed = false;
        Ok(())
    }
    pub fn connect(&mut self, addr: SocketAddr) -> Result<Stats> {
        self.exchange(TcpStream::connect_timeout(&addr, TIMEOUT)?, true)
    }
    pub fn serve_once(&mut self, listener: &TcpListener) -> Result<Stats> {
        self.exchange(listener.accept()?.0, false)
    }
    fn exchange(&mut self, mut s: TcpStream, client: bool) -> Result<Stats> {
        require(!self.failed)?;
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        let hello = self.id.to_le_bytes();
        let remote = if client {
            send(&mut s, &self.key, HELLO, &hello)?;
            recv(&mut s, &self.key, HELLO)?
        } else {
            let h = recv(&mut s, &self.key, HELLO)?;
            send(&mut s, &self.key, HELLO, &hello)?;
            h
        };
        require(remote.len() == 8 && remote != hello)?;
        let (sent, received);
        if client {
            received = self.pull(&mut s)?;
            sent = self.push(&mut s)?
        } else {
            sent = self.push(&mut s)?;
            received = self.pull(&mut s)?
        }
        Ok(Stats { sent, received })
    }
    fn push(&self, s: &mut TcpStream) -> Result<usize> {
        send(s, &self.key, SUMMARY, &encode(&self.rows, true))?;
        let req = recv(s, &self.key, REQUEST)?;
        let mut b = req.as_slice();
        let mut rows = Rows::new();
        while !b.is_empty() {
            let k = word(&mut b)?;
            require(
                rows.insert(k, *self.rows.get(&k).ok_or_else(bad)?)
                    .is_none(),
            )?
        }
        send(s, &self.key, BATCH, &encode(&rows, false))?;
        require(recv(s, &self.key, ACK)?.is_empty())?;
        Ok(rows.len())
    }
    fn pull(&mut self, s: &mut TcpStream) -> Result<usize> {
        let mut wanted = decode(&recv(s, &self.key, SUMMARY)?, true)?;
        let stamp = |e: &Edit| (e.clock, e.device);
        wanted.retain(|k, e| self.rows.get(k).is_none_or(|old| stamp(old) < stamp(e)));
        let req: Vec<_> = wanted.keys().flat_map(|k| k.to_le_bytes()).collect();
        send(s, &self.key, REQUEST, &req)?;
        let rows = decode(&recv(s, &self.key, BATCH)?, false)?;
        require(
            rows.len() == wanted.len()
                && rows
                    .iter()
                    .all(|(k, e)| wanted.get(k).map(stamp) == Some(stamp(e))),
        )?;
        if !rows.is_empty() {
            self.commit(rows)?
        }
        send(s, &self.key, ACK, &[])?;
        Ok(wanted.len())
    }
}
#[derive(Debug, PartialEq)]
pub struct Stats {
    pub sent: usize,
    pub received: usize,
}

#[test]
fn framing() {
    let key = Some([7; 32]);
    let mut b = Vec::new();
    send(&mut b, &key, BATCH, b"data").unwrap();
    for i in 0..b.len() {
        assert!(recv(&mut &b[..i], &key, BATCH).is_err())
    }
    for i in [0, 4, 6, 11, 15, 19] {
        let mut broken = b.clone();
        broken[i] ^= 1;
        assert!(recv(&mut broken.as_slice(), &key, BATCH).is_err())
    }
    b[7..11].fill(255);
    assert_eq!(
        recv(&mut b.as_slice(), &key, BATCH).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}
