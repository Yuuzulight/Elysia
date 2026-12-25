//! Pointer and ownership contracts are in include/elysia.h.
use elysia_core::peer::Peer;
use std::{
    ffi::{c_char, CStr},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};
const MISSING: i32 = 1;
const INVALID: i32 = 2;
const IO: i32 = 3;
const PANIC: i32 = 4;

#[repr(C)]
struct Row {
    key: u64,
    value: u64,
}
#[repr(C)]
#[derive(Default)]
struct Buffer {
    data: *mut Row,
    len: usize,
}

fn guard(f: impl FnOnce() -> Result<(), i32> + std::panic::UnwindSafe) -> i32 {
    match std::panic::catch_unwind(f) {
        Ok(Ok(())) => 0,
        Ok(Err(code)) => code,
        Err(payload) => {
            std::mem::forget(payload);
            PANIC
        }
    }
}

#[no_mangle]
unsafe extern "C" fn elysia_open(path: *const c_char, id: u64, out: *mut *mut Peer) -> i32 {
    guard(|| {
        let slot = out.as_mut().ok_or(INVALID)?;
        if path.is_null() || !slot.is_null() {
            return Err(INVALID);
        }
        let dir = CStr::from_ptr(path).to_str().map_err(|_| INVALID)?;
        if dir.is_empty() {
            return Err(INVALID);
        }
        *slot = Box::into_raw(Box::new(Peer::open(dir, id, None).map_err(|_| IO)?));
        Ok(())
    })
}
#[no_mangle]
unsafe extern "C" fn elysia_close(db: *mut Peer) -> i32 {
    guard(|| {
        if db.is_null() {
            return Err(INVALID);
        }
        drop(Box::from_raw(db));
        Ok(())
    })
}
#[no_mangle]
unsafe extern "C" fn elysia_get(db: *mut Peer, k: u64, out: *mut u64) -> i32 {
    guard(|| {
        let slot = out.as_mut().ok_or(INVALID)?;
        *slot = db.as_ref().ok_or(INVALID)?.get(k).ok_or(MISSING)?;
        Ok(())
    })
}
unsafe fn write(db: *mut Peer, k: u64, v: Option<u64>) -> i32 {
    guard(|| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| IO)?;
        db.as_mut()
            .ok_or(INVALID)?
            .write(now.as_millis() as u64, k, v)
            .map_err(|_| IO)
    })
}
#[no_mangle]
unsafe extern "C" fn elysia_put(db: *mut Peer, k: u64, v: u64) -> i32 {
    write(db, k, Some(v))
}
#[no_mangle]
unsafe extern "C" fn elysia_delete(db: *mut Peer, k: u64) -> i32 {
    write(db, k, None)
}
#[no_mangle]
unsafe extern "C" fn elysia_scan(db: *mut Peer, first: u64, last: u64, out: *mut Buffer) -> i32 {
    guard(|| {
        let slot = out.as_mut().ok_or(INVALID)?;
        if first > last || !slot.data.is_null() || slot.len != 0 {
            return Err(INVALID);
        }
        let rows: Box<[Row]> = db
            .as_ref()
            .ok_or(INVALID)?
            .live()
            .filter(|(k, _)| (first..=last).contains(k))
            .map(|(key, value)| Row { key, value })
            .collect();
        if !rows.is_empty() {
            slot.len = rows.len();
            slot.data = Box::into_raw(rows).cast();
        }
        Ok(())
    })
}
#[no_mangle]
unsafe extern "C" fn elysia_buffer_free(out: *mut Buffer) -> i32 {
    guard(|| {
        let slot = out.as_mut().ok_or(INVALID)?;
        if slot.data.is_null() != (slot.len == 0) {
            return Err(INVALID);
        }
        let b = std::mem::take(slot);
        if b.len != 0 {
            drop(Box::from_raw(ptr::slice_from_raw_parts_mut(b.data, b.len)))
        }
        Ok(())
    })
}
#[test]
fn boundary() {
    use ptr::{null, null_mut};
    assert_eq!(guard(|| panic!("fixture")), PANIC);
    let dir = std::env::temp_dir().join(format!("elysia-ffi-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = std::ffi::CString::new(dir.to_str().unwrap()).unwrap();
    let mut db = null_mut();
    let mut value = 0;
    let mut b = Buffer::default();
    unsafe {
        assert_eq!(elysia_open(null(), 1, &mut db), INVALID);
        assert_eq!(elysia_open(path.as_ptr(), 1, null_mut()), INVALID);
        assert_eq!(elysia_close(db), INVALID);
        assert_eq!(elysia_put(db, 1, 2), INVALID);
        assert_eq!(elysia_delete(db, 1), INVALID);
        assert_eq!(elysia_buffer_free(null_mut()), INVALID);
        assert_eq!(elysia_open(path.as_ptr(), 1, &mut db), 0);
        assert_eq!(elysia_get(db, 1, null_mut()), INVALID);
        assert_eq!(elysia_put(db, u64::MAX, 9), 0);
        assert_eq!(elysia_put(db, 1, 42), 0);
        assert_eq!(elysia_close(db), 0);
        db = null_mut();
        assert_eq!(elysia_open(path.as_ptr(), 2, &mut db), IO);
        assert!(db.is_null());
        assert_eq!(elysia_open(path.as_ptr(), 1, &mut db), 0);
        assert_eq!(elysia_get(db, 1, &mut value), 0);
        assert_eq!(value, 42);
        assert_eq!(elysia_scan(db, 2, 1, &mut b), INVALID);
        assert_eq!(elysia_scan(db, 1, u64::MAX, &mut b), 0);
        assert_eq!(b.len, 2);
        assert_eq!((*b.data).key, 1);
        assert_eq!((*b.data.add(1)).value, 9);
        assert_eq!(elysia_scan(db, 1, 1, &mut b), INVALID);
        assert_eq!(elysia_delete(db, 1), 0);
        assert_eq!(elysia_get(db, 1, &mut value), MISSING);
        assert_eq!(elysia_close(db), 0);
        assert_eq!(elysia_buffer_free(&mut b), 0);
        assert_eq!(elysia_buffer_free(&mut b), 0);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
