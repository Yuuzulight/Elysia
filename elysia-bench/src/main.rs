use elysia_core::{
    peer::Peer,
    storage::{crc, Store},
};
use std::{
    fs,
    io::{self, Result},
    net::{Shutdown, TcpListener, TcpStream},
    thread,
    time::Instant,
};

fn forward(mut src: &TcpStream, mut dst: &TcpStream) -> Result<u64> {
    let n = io::copy(&mut src, &mut dst)?;
    dst.shutdown(Shutdown::Write)?;
    Ok(n)
}

// Count both directions at the TCP payload boundary, including authentication.
fn transfer(source: &mut Peer, target: &mut Peer, edits: usize) -> Result<u64> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let relay = TcpListener::bind("127.0.0.1:0")?;
    let addr = relay.local_addr()?;
    let upstream = TcpStream::connect(server.local_addr()?)?;
    let result = thread::scope(|s| {
        let receiver = s.spawn(|| target.serve_once(&server));
        let sender = s.spawn(|| source.connect(addr));
        let downstream = relay.accept()?.0;
        let bytes = thread::scope(|pipes| -> Result<u64> {
            let back = pipes.spawn(|| forward(&upstream, &downstream));
            Ok(forward(&downstream, &upstream)? + back.join().unwrap()?)
        })?;
        assert_eq!(sender.join().unwrap()?.sent, edits);
        assert_eq!(receiver.join().unwrap()?.received, edits);

        Ok(bytes)
    });
    assert!(source.live().eq(target.live()));
    result
}

// Mirror storage::bits to exclude false positives from the miss sample.
fn mask(k: u64) -> u128 {
    let h = crc(&k.to_le_bytes());
    (1 << (h % 128)) | (1 << ((h >> 8) % 128))
}

fn main() -> Result<()> {
    let root = std::env::temp_dir().join(format!("elysia-bench-{}", std::process::id()));
    fs::create_dir(&root)?;
    let mut keys: Vec<u64> = (0..256).collect();
    for name in ["sequential", "random"] {
        if name == "random" {
            let mut seed = 42u64;
            for i in (1..keys.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                keys.swap(i, ((seed >> 32) as usize) % (i + 1));
            }
        }
        let mut db = Store::open(root.join(name))?;
        let start = Instant::now();
        for &k in &keys {
            db.write(k, Some(k))?;
        }
        println!("{name} {:.2} ops/s", 256. / start.elapsed().as_secs_f64());
    }
    let mut db = Store::open(root.join("lookup"))?;
    let mut flush = std::time::Duration::ZERO;
    for batch in 0..2 {
        for k in batch * 16..batch * 16 + 16 {
            db.write(k, Some(k))?;
        }
        let start = Instant::now();
        db.flush()?;
        flush += start.elapsed();
    }
    let start = Instant::now();
    db.compact()?;
    println!("two flushes {:?}, compact {:?}", flush, start.elapsed());
    let bloom = (0..32).map(mask).fold(0, |a, b| a | b);
    let absent: Vec<_> = (32..)
        .filter(|&k| mask(k) & bloom != mask(k))
        .take(32)
        .collect();
    for (name, queries, hit) in [
        ("hit", (0..32).collect::<Vec<_>>(), true),
        ("Bloom miss", absent, false),
    ] {
        let mut times = Vec::with_capacity(10000);
        for &k in queries.iter().cycle().take(10000) {
            let start = Instant::now();
            let value = db.get(k);
            times.push(start.elapsed().as_nanos());
            assert_eq!(value, hit.then_some(k));
        }
        times.sort_unstable();
        println!("{name} p50 {} p99 {} ns", times[4999], times[9899]);
    }
    drop(db);
    let open = |id| Peer::open(root.join(format!("peer{id}")), id, Some([42; 32]));
    let mut a = open(1)?;
    let mut b = open(2)?;
    for k in 0..64 {
        a.write(k + 1, k, Some(k))?;
    }
    transfer(&mut a, &mut b, 64)?;
    a.write(65, 0, Some(100))?;
    println!("delta {} bytes", transfer(&mut a, &mut b, 1)?);
    println!("full {} bytes", transfer(&mut a, &mut open(3)?, 64)?);
    drop((a, b));
    fs::remove_dir_all(root)
}
