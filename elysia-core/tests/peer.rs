#![cfg(feature = "std")]
use elysia_core::{
    peer::{Peer, Stats},
    storage::{crc, Store},
};
use std::{
    io::Write,
    net::{TcpListener, TcpStream},
    thread,
};
fn sync(a: &mut Peer, b: &mut Peer) -> Stats {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    thread::scope(|s| {
        let j = s.spawn(|| b.serve_once(&l).unwrap());
        let x = a.connect(l.local_addr().unwrap()).unwrap();
        assert_eq!(
            j.join().unwrap(),
            Stats {
                sent: x.received,
                received: x.sent
            }
        );
        x
    })
}
#[test]
fn reconcile() {
    let root = std::env::temp_dir().join(format!("elysia-peer-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let key = Some([4; 32]);
    let mut a = Peer::open(root.join("a"), 1, key).unwrap();
    let mut b = Peer::open(root.join("b"), 2, key).unwrap();
    a.write(1, 1, Some(10)).unwrap();
    a.write(2, 2, Some(20)).unwrap();
    assert_eq!(
        sync(&mut a, &mut b),
        Stats {
            sent: 2,
            received: 0
        }
    );
    assert_eq!(b.get(2), Some(20));
    b.write(3, 2, None).unwrap();
    assert_eq!(
        sync(&mut a, &mut b),
        Stats {
            sent: 0,
            received: 1
        }
    );
    a.write(4, 1, Some(11)).unwrap();
    b.write(4, 1, Some(12)).unwrap();
    sync(&mut a, &mut b);
    assert_eq!((a.get(1), b.get(1)), (Some(12), Some(12)));
    drop(a);
    let disk = Store::open(root.join("a")).unwrap();
    assert_eq!((disk.get(1), disk.get(2)), (Some(12), None));
    drop(disk);
    let mut a = Peer::open(root.join("a"), 1, key).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    for mode in 0..4 {
        let mut stream = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let mut bytes = b"ELYS\x01\x01\x01\x08\0\0\0".to_vec();
        bytes.extend(2u64.to_le_bytes());
        bytes.extend(crc(&bytes).to_le_bytes());
        bytes.extend([0; 32]);
        match mode {
            0 => bytes.clear(),
            1 => bytes[12] ^= 1,
            2 => bytes[6] = 0,
            _ => (),
        }
        stream.write_all(&bytes).unwrap();
        drop(stream);
        assert!(a.serve_once(&l).is_err());
    }
    assert_eq!(
        sync(&mut a, &mut b),
        Stats {
            sent: 0,
            received: 0
        }
    );
    a.write(0, 2, Some(33)).unwrap();
    sync(&mut b, &mut a);
    assert_eq!(b.get(2), Some(33));
    drop((a, b));
    std::fs::remove_dir_all(root).unwrap()
}

#[test]
fn incompatible_credentials_fail_before_sync() {
    let root = std::env::temp_dir().join(format!("elysia-credentials-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let key = Some([4; 32]);
    for (i, (client, server)) in [(key, Some([5; 32])), (None, key), (key, None)]
        .into_iter()
        .enumerate()
    {
        let mut a = Peer::open(root.join(format!("a{i}")), 1, client).unwrap();
        let mut b = Peer::open(root.join(format!("b{i}")), 2, server).unwrap();
        a.write(1, 1, Some(10)).unwrap();
        b.write(1, 2, Some(20)).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        thread::scope(|s| {
            let j = s.spawn(|| b.serve_once(&listener));
            assert!(a.connect(listener.local_addr().unwrap()).is_err());
            assert!(j.join().unwrap().is_err());
        });
        assert_eq!((a.get(2), b.get(1)), (None, None));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn keyed_wire_rejects_replay_and_modification() {
    use std::io::Read;
    let root = std::env::temp_dir().join(format!("elysia-wire-{}", std::process::id()));
    let key = [9; 32];
    let mut b = Peer::open(&root, 2, Some(key)).unwrap();
    b.write(1, 7, Some(11)).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut previous = None;
    let mut first_proof = None;
    for mode in 0..6 {
        thread::scope(|scope| {
            let server = scope.spawn(|| b.serve_once(&l));
            let mut stream = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let mut c = b"ELYS\x02\x01".to_vec();
            c.extend([3; 32]);
            stream.write_all(&c).unwrap();
            let mut s = [0; 70];
            stream.read_exact(&mut s).unwrap();
            let derive = |label: &[u8]| blake3::keyed_hash(&key, &[label, &c, &s[..38]].concat());
            assert_eq!(&s[38..], derive(b"Elysia v2 server proof").as_bytes());
            let proof = derive(b"Elysia v2 client proof");
            let old = first_proof.get_or_insert(proof);
            if mode == 5 {
                stream.write_all(old.as_bytes()).unwrap();
            } else {
                stream.write_all(proof.as_bytes()).unwrap();
                use chacha20poly1305::{aead::AeadInPlace, ChaCha20Poly1305, KeyInit};
                let session = derive(b"Elysia v2 session");
                let k = blake3::keyed_hash(session.as_bytes(), b"Elysia v2 c2s");
                let cipher = ChaCha20Poly1305::new(k.as_bytes().into());
                let mut hello = b"ELYS\x02\x01\x01".to_vec();
                hello.extend(0u64.to_le_bytes());
                hello.extend(8u32.to_le_bytes());
                let mut body = 1u64.to_le_bytes().to_vec();
                cipher
                    .encrypt_in_place(&Default::default(), &hello, &mut body)
                    .unwrap();
                hello.extend(body);
                match mode {
                    2 => hello[19] ^= 1,
                    3 => hello[6] ^= 1,
                    4 => hello[7] = 1,
                    _ => (),
                }
                stream.write_all(&hello).unwrap();
                if mode < 2 {
                    let mut reply = [0; 43];
                    stream.read_exact(&mut reply).unwrap();
                    assert_ne!(reply[19..27], 2u64.to_le_bytes());
                    if let Some(old) = previous.replace(reply) {
                        assert_ne!(reply[19..27], old[19..27]);
                    }
                    stream.write_all(&hello).unwrap();
                }
            }
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            assert_eq!(
                server.join().unwrap().unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        });
        assert_eq!(b.get(7), Some(11));
    }
    drop(b);
    std::fs::remove_dir_all(root).unwrap();
}
