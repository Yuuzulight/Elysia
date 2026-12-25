#![cfg(feature = "std")]
use elysia_core::raft::*;
use std::{collections::BTreeMap, fs, path::PathBuf};
fn dir(seed: u64) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "elysia-m3-{}-{seed}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    path
}
fn packet(from: usize, rpc: Rpc) -> Packet {
    Packet {
        from,
        to: 0,
        term: 4,
        rpc,
    }
}
#[test]
fn vote_survives_and_failed_publish_is_silent() {
    let d = dir(0);
    let mut n = Durable::open(&d, 0, 3).unwrap();
    let vote = |i| packet(i, Rpc::Vote((0, 0)));
    assert!(matches!(n.receive(vote(1)).unwrap()[0].rpc, Rpc::Granted));
    drop(n);
    fs::write(d.join("RAFT.tmp"), b"torn").unwrap();
    let mut n = Durable::open(&d, 0, 3).unwrap();
    assert!(n.receive(vote(2)).unwrap().is_empty());
    assert_eq!(n.node().voted_for(), Some(1));
    n.receive(Packet { term: 5, ..vote(2) }).unwrap();
    fs::create_dir(d.join("RAFT.tmp")).unwrap();
    assert!(n.receive(Packet { term: 6, ..vote(1) }).is_err());
    assert_eq!(n.node().term(), 5);
    assert!(n.tick().is_err());
    assert_eq!(Durable::open(&d, 0, 3).unwrap().node().voted_for(), Some(2));
    fs::remove_dir_all(d).unwrap()
}
#[test]
fn chunk_restart_and_boundary() {
    for matching in [false, true] {
        let d = dir(1);
        let mut n = Durable::open(&d, 0, 3).unwrap();
        let mut suffix = vec![(1, 9); 66];
        if !matching {
            suffix[64] = (2, 10)
        }
        n.receive(packet(
            1,
            Rpc::Append {
                base: 0,
                base_term: 0,
                commit: 1,
                suffix,
            },
        ))
        .unwrap();
        let bytes: Vec<_> = (0..65)
            .flat_map(|_| [1u64, 9])
            .flat_map(u64::to_le_bytes)
            .collect();
        let chunk = |offset: usize, done| {
            packet(
                1,
                Rpc::InstallSnapshot {
                    index: 65,
                    last_term: 1,
                    offset,
                    data: bytes[offset..bytes.len().min(offset + CHUNK)].to_vec(),
                    done,
                },
            )
        };
        assert!(n.receive(chunk(0, true)).unwrap().is_empty());
        n.receive(chunk(0, false)).unwrap();
        drop(n);
        let mut n = Durable::open(&d, 0, 3).unwrap();
        assert!(matches!(
            n.receive(chunk(CHUNK, true)).unwrap()[0].rpc,
            Rpc::Progress { offset: 0, .. }
        ));
        n.receive(chunk(0, false)).unwrap();
        n.receive(chunk(0, false)).unwrap();
        assert!(n.receive(chunk(CHUNK, false)).unwrap().is_empty());
        assert_eq!(n.node().committed().len(), 1);
        n.receive(chunk(CHUNK, true)).unwrap();
        drop(n);
        let n = Durable::open(&d, 0, 3).unwrap();
        assert_eq!(n.node().snapshot(), (65, 1, bytes.as_slice()));
        assert_eq!(n.node().log().len(), usize::from(matching));
        fs::remove_dir_all(d).unwrap()
    }
}
#[test]
fn jepsen() {
    for seed in [328u64, 991] {
        let d = dir(seed);
        let mut state = seed;
        let mut rand = |m: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as usize % m
        };
        let open = |i: usize| Durable::open(d.join(i.to_string()), i, 3).unwrap();
        let mut nodes: Vec<_> = (0..3).map(open).collect();
        let mut queue = vec![];
        let mut leaders = BTreeMap::new();
        let mut links = BTreeMap::new();
        let mut completed: Vec<Entry> = vec![];
        let mut invoked = BTreeMap::new();
        let mut mask = 0;
        for tick in 1..=10000u64 {
            if tick % 250 == 1 {
                mask = 1 << rand(3)
            }
            if tick % 250 == 61 {
                mask = 0
            }
            if tick % 173 == 0 {
                let i = rand(3);
                let before = nodes[i].node().checkpoint();
                drop(nodes.remove(i));
                nodes.insert(i, open(i));
                assert_eq!(nodes[i].node().checkpoint(), before)
            }
            for (i, n) in nodes.iter_mut().enumerate() {
                queue.extend(n.tick().unwrap());
                if tick % 75 == 0 && n.propose(tick * 3 + i as u64).unwrap().is_some() {
                    invoked.insert(tick * 3 + i as u64, completed.len());
                }
                if n.node().committed().len() >= n.node().snapshot().0 + 65 {
                    n.compact().unwrap()
                }
            }
            let mut batch = std::mem::take(&mut queue);
            while !batch.is_empty() {
                let p = batch.swap_remove(rand(batch.len()));
                if ((mask >> p.from) ^ (mask >> p.to)) & 1 != 0 || rand(100) < 10 {
                    continue;
                }
                if rand(100) < 8 {
                    queue.push(p.clone())
                }
                if rand(100) < 15 {
                    queue.push(p);
                    continue;
                }
                let n = &mut nodes[p.to];
                let i = p.to;
                queue.extend(n.receive(p).unwrap());
                if n.node().role() == Role::Leader {
                    assert_eq!(*leaders.entry(n.node().term()).or_insert(i), i)
                }
            }
            for n in &nodes {
                let h = n.node().history();
                // A unique command and predecessor per (index,term) implies identical prefixes by induction.
                for (i, &(term, value)) in h.iter().enumerate() {
                    let link = (value, i.checked_sub(1).map(|j| h[j].0));
                    assert_eq!(*links.entry((i, term)).or_insert(link), link)
                }
                let c = n.node().committed();
                assert!(completed.starts_with(c) || c.starts_with(&completed));
                for (i, &(_, value)) in c.iter().enumerate().skip(completed.len()) {
                    assert!(invoked[&value] <= i);
                    assert!(!completed.iter().any(|e| e.1 == value));
                    completed.push(c[i])
                }
            }
        }
        assert!(completed.len() > 65);
        fs::remove_dir_all(d).unwrap()
    }
}

#[test]
fn lagging_follower_catches_up_from_compacted_leader() {
    let mut leader = Node::new(0, 3);
    let mut peer = Node::new(1, 3);
    let mut lag = Node::new(2, 3);
    for _ in 0..6 {
        for p in leader.tick().into_iter().filter(|p| p.to == 1) {
            for reply in peer.receive(p) {
                leader.receive(reply);
            }
        }
    }
    for v in 0..130 {
        assert!(leader.propose(v).is_some())
    }
    for reply in peer.receive(leader.tick().remove(0)) {
        leader.receive(reply);
    }
    leader.compact();
    assert!(leader.log().is_empty());
    leader.propose(130);
    let mut chunks = 0;
    for _ in 0..6 {
        let p = leader.tick().pop().unwrap();
        if let Rpc::InstallSnapshot { ref data, .. } = p.rpc {
            assert!(data.len() <= CHUNK);
            chunks += 1
        }
        for r in lag.receive(p) {
            leader.receive(r);
        }
    }
    assert_eq!(chunks, 3);
    assert_eq!(lag.snapshot(), leader.snapshot());
    assert_eq!(lag.committed().len(), 131);
    assert_eq!(lag.log(), &[(1, 130)]);
}

fn snapshot_chunk(index: usize, offset: usize) -> Packet {
    let bytes: Vec<_> = (0..index as u64)
        .flat_map(|v| [1, v])
        .flat_map(u64::to_le_bytes)
        .collect();
    let end = (offset + CHUNK).min(bytes.len());
    packet(
        1,
        Rpc::InstallSnapshot {
            index,
            last_term: 1,
            offset,
            data: bytes[offset..end].to_vec(),
            done: end == bytes.len(),
        },
    )
}

#[test]
fn transfer_rejects_older_same_term_chunks() {
    let mut n = Node::new(0, 3);
    for (index, offset, stale) in [
        (65, 0, false),
        (130, 0, false),
        (65, 0, true),
        (130, 1024, false),
        (65, 1024, true),
    ] {
        let reply = n.receive(snapshot_chunk(index, offset));
        if stale {
            assert!(reply.is_empty())
        } else {
            assert!(
                matches!(reply[0].rpc,Rpc::Progress{index:i,offset:o} if i==index && o==offset+CHUNK)
            );
        }
        assert!(n.committed().is_empty());
    }
    assert!(matches!(
        n.receive(snapshot_chunk(130, 2048))[0].rpc,
        Rpc::Ack(130)
    ));
    assert_eq!(n.snapshot().0, 130);
    assert_eq!(n.committed().len(), 130);
}

#[test]
fn transfer_clears_on_local_election() {
    let mut n = Node::new(0, 3);
    n.receive(snapshot_chunk(65, 0));
    for _ in 0..9 {
        n.tick();
    }
    assert_eq!(n.term(), 5);
    let reply = n.receive(Packet {
        term: 5,
        from: 2,
        ..snapshot_chunk(65, 1024)
    });
    assert!(matches!(
        reply[0].rpc,
        Rpc::Progress {
            index: 65,
            offset: 0
        }
    ));
    assert!(n.committed().is_empty());
}
