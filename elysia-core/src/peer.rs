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

use chacha20poly1305::{
    aead::{AeadInPlace, KeyInit},
    ChaCha20Poly1305, Nonce,
};

struct Lane {
    cipher: ChaCha20Poly1305,
    direction: u8,
    seq: u64,
}
impl Lane {
    fn nonce(&self) -> Result<Nonce> {
        require(self.seq != u64::MAX)?;
        let mut n = Nonce::default();
        n[4..].copy_from_slice(&self.seq.to_le_bytes());
        Ok(n)
    }
    fn header(&self, kind: u8, len: usize) -> Vec<u8> {
        let mut h = b"ELYS\x02".to_vec();
        h.extend([kind, self.direction]);
        h.extend(self.seq.to_le_bytes());
        h.extend((len as u32).to_le_bytes());
        h
    }
    fn send(&mut self, w: &mut impl Write, kind: u8, data: &[u8]) -> Result<()> {
        require(data.len() <= MAX)?;
        let h = self.header(kind, data.len());
        let mut body = data.to_vec();
        self.cipher
            .encrypt_in_place(&self.nonce()?, &h, &mut body)
            .map_err(|_| bad())?;
        self.seq += 1;
        w.write_all(&h)?;
        w.write_all(&body)
    }
    fn recv(&mut self, r: &mut impl Read, kind: u8) -> Result<Vec<u8>> {
        let mut h = [0; 19];
        r.read_exact(&mut h)?;
        let len = u32::from_le_bytes(h[15..].try_into().unwrap()) as usize;
        require(len <= MAX && self.header(kind, len) == h)?;
        let nonce = self.nonce()?;
        let mut body = alloc::vec![0;len+16];
        r.read_exact(&mut body)?;
        self.cipher
            .decrypt_in_place(&nonce, &h, &mut body)
            .map_err(|_| bad())?;
        self.seq += 1;
        Ok(body)
    }
}

struct Session {
    tx: Lane,
    rx: Lane,
}
fn handshake(io: &mut (impl Read + Write), key: &[u8; 32], client: bool) -> Result<Session> {
    let mut local = [0; 32];
    getrandom::fill(&mut local).map_err(|_| Error::other("OS randomness unavailable"))?;
    negotiate(io, key, client, local)
}
fn negotiate(
    io: &mut (impl Read + Write),
    key: &[u8; 32],
    client: bool,
    local: [u8; 32],
) -> Result<Session> {
    let challenge = |role: u8, nonce: [u8; 32]| {
        let mut msg = b"ELYS\x02".to_vec();
        msg.push(role);
        msg.extend(nonce);
        msg
    };
    let ours = challenge(client as u8, local);
    let mut theirs = [0; 38];
    if client {
        io.write_all(&ours)?;
    }
    io.read_exact(&mut theirs[..6])?;
    require(&theirs[..5] == b"ELYS\x02" && theirs[5] == (!client) as u8)?;
    io.read_exact(&mut theirs[6..])?;
    if !client {
        io.write_all(&ours)?;
    }
    let (c, s): (&[u8], &[u8]) = if client {
        (&ours, &theirs)
    } else {
        (&theirs, &ours)
    };
    let derive = |label: &[u8]| blake3::keyed_hash(key, &[label, c, s].concat());
    let server = derive(b"Elysia v2 server proof");
    let caller = derive(b"Elysia v2 client proof");
    if !client {
        io.write_all(server.as_bytes())?;
    }
    let mut proof = [0; 32];
    io.read_exact(&mut proof)?;
    require(blake3::Hash::from(proof) == if client { server } else { caller })?;
    if client {
        io.write_all(caller.as_bytes())?;
    }
    let root = derive(b"Elysia v2 session");
    let lane = |direction: u8| {
        let label = if direction == 1 {
            b"Elysia v2 c2s"
        } else {
            b"Elysia v2 s2c"
        };
        let k = blake3::keyed_hash(root.as_bytes(), label);
        Lane {
            cipher: ChaCha20Poly1305::new(k.as_bytes().into()),
            direction,
            seq: 0,
        }
    };
    Ok(Session {
        tx: lane(client as u8),
        rx: lane((!client) as u8),
    })
}

struct Channel<T> {
    io: T,
    session: Option<Session>,
}
impl<T: Read + Write> Channel<T> {
    fn send(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        let w = &mut self.io;
        if let Some(session) = &mut self.session {
            return session.tx.send(w, kind, data);
        }
        require(data.len() <= MAX)?;
        let mut b = b"ELYS\x01".to_vec();
        b.extend([kind, 0]);
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b.extend(crc(&b).to_le_bytes());
        w.write_all(&b)
    }
    fn recv(&mut self, kind: u8) -> Result<Vec<u8>> {
        let r = &mut self.io;
        if let Some(session) = &mut self.session {
            return session.rx.recv(r, kind);
        }
        let mut h = [0; 11];
        r.read_exact(&mut h)?;
        require(&h[..5] == b"ELYS\x01" && h[5] == kind && h[6] == 0)?;
        let n = u32::from_le_bytes(h[7..].try_into().unwrap()) as usize;
        require(n <= MAX)?;
        let mut b = h.to_vec();
        b.resize(15 + n, 0);
        r.read_exact(&mut b[11..])?;
        require(b[n + 11..] == crc(&b[..n + 11]).to_le_bytes())?;
        Ok(b[11..].to_vec())
    }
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
        let session = self
            .key
            .as_ref()
            .map(|k| handshake(&mut s, k, client))
            .transpose()?;
        let mut s = Channel { io: s, session };
        let hello = self.id.to_le_bytes();
        let remote = if client {
            s.send(HELLO, &hello)?;
            s.recv(HELLO)?
        } else {
            let h = s.recv(HELLO)?;
            s.send(HELLO, &hello)?;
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
    fn push(&self, s: &mut Channel<TcpStream>) -> Result<usize> {
        s.send(SUMMARY, &encode(&self.rows, true))?;
        let req = s.recv(REQUEST)?;
        let mut b = req.as_slice();
        let mut rows = Rows::new();
        while !b.is_empty() {
            let k = word(&mut b)?;
            require(
                rows.insert(k, *self.rows.get(&k).ok_or_else(bad)?)
                    .is_none(),
            )?
        }
        s.send(BATCH, &encode(&rows, false))?;
        require(s.recv(ACK)?.is_empty())?;
        Ok(rows.len())
    }
    fn pull(&mut self, s: &mut Channel<TcpStream>) -> Result<usize> {
        let mut wanted = decode(&s.recv(SUMMARY)?, true)?;
        let stamp = |e: &Edit| (e.clock, e.device);
        wanted.retain(|k, e| self.rows.get(k).is_none_or(|old| stamp(old) < stamp(e)));
        let req: Vec<_> = wanted.keys().flat_map(|k| k.to_le_bytes()).collect();
        s.send(REQUEST, &req)?;
        let rows = decode(&s.recv(BATCH)?, false)?;
        require(
            rows.len() == wanted.len()
                && rows
                    .iter()
                    .all(|(k, e)| wanted.get(k).map(stamp) == Some(stamp(e))),
        )?;
        if !rows.is_empty() {
            self.commit(rows)?
        }
        s.send(ACK, &[])?;
        Ok(wanted.len())
    }
}
#[derive(Debug, PartialEq)]
pub struct Stats {
    pub sent: usize,
    pub received: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn pair(seed: u8) -> (Session, Session) {
        let key = [7; 32];
        let mut c = Cursor::new(Vec::new());
        // Capture each flight and feed it to the opposite role.
        assert!(negotiate(&mut c, &key, true, [seed; 32]).is_err());
        let mut server = Wire::new(c.into_inner());
        assert!(negotiate(&mut server, &key, false, [4; 32]).is_err());
        let mut client = Wire::new(server.output.clone());
        let a = negotiate(&mut client, &key, true, [seed; 32]).unwrap();
        let mut replay = Wire::new(client.output.clone());
        assert!(negotiate(&mut replay, &key, false, [5; 32]).is_err());
        assert!(negotiate(
            &mut Wire::new(server.output.clone()),
            &key,
            true,
            [seed + 1; 32]
        )
        .is_err());
        assert!(negotiate(&mut Wire::new(server.output), &[8; 32], true, [seed; 32]).is_err());
        let b = negotiate(&mut Wire::new(client.output), &key, false, [4; 32]).unwrap();
        (a, b)
    }
    struct Wire {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }
    impl Wire {
        fn new(data: Vec<u8>) -> Self {
            Self {
                input: Cursor::new(data),
                output: Vec::new(),
            }
        }
    }
    impl Read for Wire {
        fn read(&mut self, b: &mut [u8]) -> Result<usize> {
            self.input.read(b)
        }
    }
    impl Write for Wire {
        fn write(&mut self, b: &[u8]) -> Result<usize> {
            self.output.write(b)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn framing() {
        let (mut a, mut b) = pair(1);
        let (mut other, mut peer) = pair(2);
        let data = b"private delta";
        let frame = |lane: &mut Lane| {
            let mut v = Vec::new();
            lane.send(&mut v, BATCH, data).unwrap();
            v
        };
        let v = frame(&mut a.tx);
        assert_ne!(&v[19..19 + data.len()], data);
        assert_ne!(
            &v[19..19 + data.len()],
            &frame(&mut other.tx)[19..19 + data.len()]
        );
        assert!(peer.rx.recv(&mut v.as_slice(), BATCH).is_err());
        let next = frame(&mut a.tx);
        assert!(b.rx.recv(&mut next.as_slice(), BATCH).is_err());
        for i in 0..v.len() {
            assert!(b.rx.recv(&mut &v[..i], BATCH).is_err());
            let mut broken = v.clone();
            broken[i] ^= 1;
            assert!(b.rx.recv(&mut broken.as_slice(), broken[5]).is_err());
        }
        assert_eq!(b.rx.recv(&mut v.as_slice(), BATCH).unwrap(), data);
        assert!(b.rx.recv(&mut v.as_slice(), BATCH).is_err());
        assert_eq!(b.rx.recv(&mut next.as_slice(), BATCH).unwrap(), data);
        a.tx.seq = u64::MAX;
        assert!(a.tx.send(&mut Vec::new(), BATCH, data).is_err());
        b.rx.seq = u64::MAX;
        assert!(b.rx.nonce().is_err());
    }
}
