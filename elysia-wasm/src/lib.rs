//! Single-threaded studio instance. Output slice valid until next call.
use elysia_core::sim::Sim;
use std::cell::RefCell;
thread_local! {static STATE:RefCell<(Sim,Vec<u32>)>=RefCell::new((Sim::new(3,1),vec![]));}
#[no_mangle]
pub extern "C" fn reset(seed: u32) {
    STATE.with(|s| *s.borrow_mut() = (Sim::new(3, seed as u64), vec![]))
}
#[no_mangle]
pub extern "C" fn step(op: u32, a: u32, b: u32, c: u32) -> *const u32 {
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        let (sim, out) = &mut *state;
        let i = a as usize;
        match op {
            0 => sim.tick(),
            1 if i < 3 => sim.kill(i),
            2 if i < 3 => sim.restart(i),
            3 => sim.partition = a,
            4 if a <= 100 => {
                sim.drop_percent = a;
                sim.reorder = b != 0
            }
            5 if i < 3 => {
                if sim.propose(i, b as u64).is_none() {
                    return std::ptr::null();
                }
            }
            6 | 7 if i < 2 => sim.devices[i].edit(c as u64, 0, (op == 6).then_some(b as u64)),
            8 => sim.sync(c as u64),
            _ => return std::ptr::null(),
        }
        out.clear();
        for j in 0..3 {
            out.extend(sim.node(j).map_or([0; 3], |n| {
                [
                    1 + n.role() as u32,
                    n.term() as u32,
                    n.committed().len() as u32,
                ]
            }))
        }
        for d in &sim.devices {
            let v = d.get(0);
            out.extend([v.is_some() as u32, v.unwrap_or_default() as u32])
        }
        out.as_ptr()
    })
}
