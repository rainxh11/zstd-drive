//! Exercise the actual filter index with deterministic, memory-only stream I/O.
//! The Hyper-V harness covers the native codec and NTFS calls separately.
extern crate alloc;
use std::cell::{Cell, RefCell};
use zd_wire::*;
#[allow(clippy::upper_case_acronyms)]
type PVOID = *mut std::ffi::c_void;
type KResult<T> = Result<T, i32>;
const INVALID: i32 = -1;
const BAD: i32 = -2;
const OOM: i32 = -3;
fn reserve<T>(n: usize) -> KResult<Vec<T>> {
    Ok(Vec::with_capacity(n))
}
fn bytes(n: usize) -> KResult<Vec<u8>> {
    Ok(vec![0; n])
}
mod cache {
    pub fn update(f: impl FnOnce(&mut zd_wire::Counters)) {
        f(&mut Default::default())
    }
}
mod codec {
    use super::*;
    // Identity frames suffice here: create the initial sparse file directly
    // from an existing index and exercise reads, overwrites and publication.
    pub fn block(encode: bool, src: &[u8], dst: &mut [u8]) -> KResult<usize> {
        assert!(encode);
        dst.copy_from_slice(src);
        Ok(BLOCK)
    }
}
mod disk {
    use super::*;
    pub fn check(_: i32) -> KResult<()> {
        unreachable!()
    }
    pub unsafe fn zd_uuid(_: *mut u8) -> i32 {
        unreachable!()
    }
    pub unsafe fn zd_stopping() -> u8 {
        unreachable!()
    }
    pub unsafe fn zd_parallel(_: unsafe extern "C" fn(PVOID), _: PVOID, _: usize, _: u32) {
        unreachable!()
    }
    pub fn eligible(_: u32, _: u64) -> bool {
        unreachable!()
    }
    pub struct Info {
        pub id: u64,
        pub size: u64,
        pub links: u32,
        pub attr: u32,
    }
    #[derive(Default)]
    pub struct File {
        pub data: RefCell<Vec<u8>>,
        pub writes: RefCell<Vec<(usize, usize)>>,
        pub fail_header: Cell<bool>,
    }
    impl File {
        pub fn info(&self) -> KResult<Info> {
            Ok(Info {
                id: 1,
                size: self.data.borrow().len() as u64,
                links: 1,
                attr: 0,
            })
        }
        pub fn read(&self, at: u64, b: &mut [u8]) -> KResult<()> {
            let p = at as usize;
            b.copy_from_slice(self.data.borrow().get(p..p + b.len()).ok_or(BAD)?);
            Ok(())
        }
        pub fn write(&self, at: u64, b: &[u8]) -> KResult<()> {
            let p = at as usize;
            if self.fail_header.get() && p < 8192 {
                return Err(BAD);
            }
            let mut data = self.data.borrow_mut();
            if data.len() < p + b.len() {
                data.resize(p + b.len(), 0)
            }
            data[p..p + b.len()].copy_from_slice(b);
            self.writes.borrow_mut().push((p, b.len()));
            Ok(())
        }
        pub fn flush(&self) -> KResult<()> {
            Ok(())
        }
        pub fn open(_: &[u16], _: u32) -> KResult<Self> {
            unreachable!()
        }
        pub fn ctl(&self, _: u32, _: &[u8], _: &mut [u8]) -> KResult<usize> {
            unreachable!()
        }
        pub fn discard(&self) -> KResult<()> {
            unreachable!()
        }
        pub fn stamp(&self, _: &Info) -> KResult<()> {
            unreachable!()
        }
    }
}
#[allow(dead_code)]
#[path = "src/index.rs"]
mod index;
const ID: [u8; 32] = [3; 32];
fn fixture() -> disk::File {
    let f = disk::File::default();
    let mut header = [0; 4096];
    header[..8].copy_from_slice(&INDEX_MAGIC);
    header[8..40].copy_from_slice(&ID);
    header[40..48].copy_from_slice(&1u64.to_le_bytes());
    header[48..56].copy_from_slice(&LIMIT.to_le_bytes());
    header[56..64].copy_from_slice(&8192u64.to_le_bytes());
    let table = vec![0; LIMIT as usize / BLOCK * 48];
    header[64..96].copy_from_slice(blake3::hash(&table).as_bytes());
    let digest = blake3::hash(&header[..96]);
    header[96..128].copy_from_slice(digest.as_bytes());
    f.write(4096, &header).unwrap();
    f.write(8192, &table).unwrap();
    f.writes.borrow_mut().clear();
    f
}
fn load(f: &disk::File) -> index::Index {
    index::Index::load(f, ID).unwrap()
}
#[test]
fn repeated_edits_reuse_one_page_and_leave_the_active_index_intact() {
    let f = fixture();
    let offset = BLOCK as u64 + 27;
    load(&f).change(&f, offset, Some(&[77])).unwrap();
    f.writes.borrow_mut().clear();
    load(&f).change(&f, offset, Some(&[77])).unwrap();
    assert!(f.writes.borrow().is_empty());
    load(&f).change(&f, offset, Some(&[78])).unwrap();
    assert_eq!(
        f.writes.borrow().iter().map(|e| e.1).collect::<Vec<_>>(),
        [BLOCK, 4096, 4096]
    );
    f.fail_header.set(true);
    assert!(load(&f).change(&f, offset, Some(&[79])).is_err());
    let mut b = [0];
    load(&f).read(&f, offset, &mut b).unwrap();
    assert_eq!(b, [78]);
}
#[test]
fn cross_block_holes_truncation_and_corruption() {
    let f = fixture();
    let offset = BLOCK as u64 - 2;
    load(&f).change(&f, offset, Some(b"abcdefg")).unwrap();
    load(&f).change(&f, offset + 3, None).unwrap();
    load(&f).change(&f, offset + 7, None).unwrap();
    let mut b = [0; 7];
    load(&f).read(&f, offset, &mut b).unwrap();
    assert_eq!(&b, b"abc\0\0\0\0");
    assert!(load(&f).change(&f, LIMIT, Some(b"x")).is_err());
    let data = f.data.borrow();
    let table = u64::from_le_bytes(data[56..64].try_into().unwrap()) as usize;
    let frame = u64::from_le_bytes(data[table..table + 8].try_into().unwrap()) as usize;
    drop(data);
    f.data.borrow_mut()[frame] ^= 1;
    assert!(load(&f).read(&f, 0, &mut b).is_err());
    assert_eq!(load(&f).read(&f, BLOCK as u64, &mut b).unwrap(), 5);
    assert_eq!(b[0], b'c');
    f.data.borrow_mut()[table] ^= 1;
    assert!(index::Index::load(&f, ID).is_err());
}
