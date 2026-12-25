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
