use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};
#[test]
fn roundtrip() {
    let root = std::env::temp_dir().join(format!("elysia-cli-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let command = |id: &str, args: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_elysia"));
        c.arg(root.join(id))
            .arg(id)
            .args(args.split_whitespace())
            .env("ELYSIA_KEY", "ab".repeat(32));
        c
    };
    let run = |id: &str, args: &str| {
        let out = command(id, args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run("1", "put 2 7");
    run("2", "put 1 8");
    assert_eq!(run("1", "status"), "device=1 live=1");
    assert!(!command("1", "serve 127.0.0.1:0 --once")
        .env_remove("ELYSIA_KEY")
        .output()
        .unwrap()
        .status
        .success());
    for i in 0..4 {
        let mut server = command("1", "serve 127.0.0.1:0 --once")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = BufReader::new(server.stdout.take().unwrap());
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        let args = format!("sync {}", line.trim().strip_prefix("listening ").unwrap());
        if i == 0 {
            assert!(!command("2", &args)
                .env("ELYSIA_KEY", "cd".repeat(32))
                .output()
                .unwrap()
                .status
                .success());
        } else {
            let stats = run("2", &args);
            if i == 2 {
                assert_eq!(stats, "Stats { sent: 0, received: 0 }")
            }
        }
        assert_eq!(server.wait().unwrap().success(), i != 0);
        if i == 1 {
            assert_eq!(run("1", "scan"), "1 8\n2 7");
            assert_eq!(run("2", "get 2"), "7")
        }
        if i == 2 {
            run("2", "del 2");
        }
    }
    assert_eq!(run("1", "scan"), "1 8");
    assert!(!command("1", "get 2").output().unwrap().status.success());
    std::fs::remove_dir_all(root).unwrap();
}
