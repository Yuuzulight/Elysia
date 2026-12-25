use elysia_core::{raft::Role, sim::Sim, storage::*, sync::*};
#[test]
fn recovery() {
    use std::fs;
    let p = std::env::temp_dir().join(format!("elysia-{}-wal", std::process::id()));
    fs::File::create_new(&p).unwrap();
    let mut s = Store::open(&p).unwrap();
    s.write(1, Some(42)).unwrap();
    s.flush();
    assert_eq!(s.get(1), Some(42));
    s.write(1, None).unwrap();
    s.flush();
    s.compact();
    assert_eq!(s.get(1), None);
    drop(s);
    let mut b = fs::read(&p).unwrap();
    for end in 28..b.len() {
        fs::write(&p, &b[..end]).unwrap();
        assert_eq!(Store::open(&p).unwrap().get(1), Some(42));
        assert_eq!(fs::metadata(&p).unwrap().len(), 28)
    }
    fs::write(&p, &b).unwrap();
    assert_eq!(Store::open(&p).unwrap().get(1), None);
    b[9] ^= 1;
    fs::write(&p, &b).unwrap();
    assert!(Store::open(&p).is_err());
    assert_eq!(fs::read(&p).unwrap(), b);
    fs::remove_file(p).unwrap();
}
#[test]
fn offline() {
    let (mut a, mut b) = (Replica::new(1), Replica::new(2));
    a.edit(99, 1, Some(1));
    let stale = a.delta(&b.digest());
    b.merge(0, stale.clone());
    a.edit(100, 1, Some(2));
    b.edit(100, 1, None);
    a.merge(0, b.delta(&a.digest()));
    a.merge(0, stale);
    assert_eq!(a.get(1), None);
    assert!(a.delta(&b.digest()).is_empty());
    a.edit(1, 1, Some(3));
    b.merge(1, a.delta(&b.digest()));
    assert_eq!(b.get(1), Some(3))
}
fn run(s: &mut Sim, n: usize) {
    for _ in 0..n {
        s.tick()
    }
}
fn leader(s: &Sim, n: usize) -> Option<usize> {
    (0..n).find(|&i| s.node(i).is_some_and(|x| x.role() == Role::Leader))
}
#[test]
fn minority_cannot_commit() {
    let mut s = Sim::new(3, 1);
    run(&mut s, 15);
    assert_eq!(leader(&s, 3), Some(0));
    s.partition = 1;
    s.propose(0, 999).unwrap();
    run(&mut s, 30);
    assert!(s.history().is_empty());
    let i = (1..3)
        .find(|&i| s.node(i).unwrap().role() == Role::Leader)
        .unwrap();
    s.propose(i, 7).unwrap();
    run(&mut s, 6);
    s.partition = 0;
    run(&mut s, 10);
    for j in 0..3 {
        assert_eq!(s.node(j).unwrap().committed(), &[(2, 7)])
    }
}
#[test]
fn ordered_completed_appends() {
    for n in 3..=5 {
        let mut s = Sim::new(n, 42);
        s.drop_percent = 17;
        s.reorder = true;
        let mut completed = vec![];
        for t in 0..500 {
            if t % 100 == 20 {
                s.kill(0)
            }
            if t % 100 == 50 {
                s.restart(0)
            }
            if t % 10 == 0 {
                if let Some(i) = leader(&s, n) {
                    s.propose(i, t);
                }
            }
            s.devices[(t % 2) as usize].edit(t, t % 7, (t % 3 != 0).then_some(t));
            if t % 13 == 0 {
                s.sync(t)
            }
            s.tick();
            let values: Vec<_> = s.history().iter().map(|x| x.1).collect();
            assert!(values.starts_with(&completed) && values.windows(2).all(|w| w[0] < w[1]));
            completed = values;
        }
        assert!(completed.len() > 10);
        s.drop_percent = 0;
        run(&mut s, 40);
        let i = leader(&s, n).unwrap();
        s.propose(i, 501).unwrap();
        run(&mut s, 10);
        for j in 0..n {
            assert_eq!(s.node(j).unwrap().committed(), s.history())
        }
        assert_eq!(s.history().last().unwrap().1, 501);
        s.sync(501);
    }
}
