use elysia_core::peer::Peer;
use std::{
    env,
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    time::{SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
enum Command {
    Get(u64),
    Write(u64, Option<u64>),
    Scan(u64, u64),
    Status,
    Network(SocketAddr, bool, bool),
}
fn main() {
    if let Err(e) = run() {
        eprintln!("elysia: {e}");
        std::process::exit(1)
    }
}
fn run() -> Result<()> {
    use Command::*;
    let args: Vec<_> = env::args().skip(1).collect();
    let [dir, id, op, rest @ ..] = args.as_slice() else {
        return Err("usage: elysia DIR DEVICE get|put|del|scan|status|serve|sync ...".into());
    };
    let cmd = match (op.as_str(), rest) {
        ("get", [k]) => Get(k.parse()?),
        ("put", [k, v]) => Write(k.parse()?, Some(v.parse()?)),
        ("del", [k]) => Write(k.parse()?, None),
        ("scan", []) => Scan(0, u64::MAX),
        ("scan", [a, b]) if a.parse::<u64>()? <= b.parse()? => Scan(a.parse()?, b.parse()?),
        ("status", []) => Status,
        ("serve" | "sync", [addr]) => Network(addr.parse()?, op == "serve", false),
        ("serve", [addr, opt]) if opt == "--once" => Network(addr.parse()?, true, true),
        _ => return Err("invalid command or arguments".into()),
    };
    let key = if matches!(cmd, Network(..)) {
        let s = env::var("ELYSIA_KEY")?;
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("ELYSIA_KEY requires 64 hex digits".into());
        }
        let mut bytes = [0; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)?
        }
        Some(bytes)
    } else {
        None
    };
    let id = id.parse()?;
    let mut db = Peer::open(dir, id, key)?;
    match cmd {
        Get(k) => println!("{}", db.get(k).ok_or("key missing")?),
        Write(k, v) => db.write(
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
            k,
            v,
        )?,
        Scan(a, b) => {
            for (k, v) in db.live().filter(|(k, _)| (a..=b).contains(k)) {
                println!("{k} {v}")
            }
        }
        Status => println!("device={id} live={}", db.live().count()),
        Network(addr, false, _) => println!("{:?}", db.connect(addr)?),
        Network(addr, true, once) => {
            let listener = TcpListener::bind(addr)?;
            println!("listening {}", listener.local_addr()?);
            io::stdout().flush()?;
            loop {
                match db.serve_once(&listener) {
                    Ok(stats) => println!("{stats:?}"),
                    Err(e) if !once && !db.needs_reopen() => eprintln!("session failed: {e}"),
                    Err(e) => return Err(e.into()),
                }
                if once {
                    break;
                }
            }
        }
    }
    Ok(())
}
