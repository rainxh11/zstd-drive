use std::{
    mem::MaybeUninit,
    ptr::{self, NonNull},
};
use winfsp_driver::{ioq::*, irp::*, status::*, transfer::*, volume::*, wire::*};

#[test]
fn fresh_and_retry_are_distinct() {
    for old in 0..16 {
        for parent in 0..16 {
            for major in [READ, WRITE] {
                let mut raw = ptr::without_provenance_mut(0xdead0000 | old);
                let tag = Locks::from_bits(parent & 3).unwrap();
                let top = Locks::from_bits(parent >> 2).unwrap();
                let slot = MaybeUninit::new(raw);
                let mut slots = [slot; 4];
                let req = NonNull::without_provenance(0x1000usize.try_into().unwrap());
                let mut c = Context::dispatch(
                    major,
                    &mut slots[2],
                    Parent::SameNode {
                        held: tag,
                        inherited: top,
                    },
                )
                .unwrap();
                assert_eq!(c.request(), None);
                assert_eq!(c.held(), Locks::NONE);
                assert_eq!(c.inherited(), tag.union(top));
                c.install(req).unwrap();
                assert_eq!(c.install(req), Err(ContextError::AlreadyInstalled));
                c.acquired(Locks::FULL).unwrap();
                let needed = Locks::FULL.without(tag.union(top));
                assert_eq!(c.held(), needed);
                // SAFETY: all four slots were initialized above.
                let mut values = slots.map(|v| unsafe { v.assume_init() });
                assert_eq!([values[0], values[1], values[3]], [raw; 3]);
                let mut retry = Context::retry(&mut values[2]);
                assert_eq!(retry.held(), needed);
                assert_eq!(retry.request(), Some(req));
                retry.released(Locks::FULL).unwrap();
                assert_eq!(retry.take(), Some(req));
                assert_eq!(retry.take(), None);
                assert_eq!(retry.inherited(), tag.union(top));
                let ctx = Context::retry(&mut raw);
                assert_eq!(ctx.held().bits(), old as u8 & 3);
            }
        }
    }
}

#[test]
fn entry_guards() {
    let mut slot = MaybeUninit::uninit();
    for (marker, locks) in [
        (0, Locks::NONE),
        (1, Locks::FULL),
        (4, Locks::MAIN),
        (65535, Locks::FULL),
    ] {
        let mut c = Context::dispatch(READ, &mut slot, Parent::marker(marker).unwrap()).unwrap();
        assert_eq!(c.inherited(), locks);
        let ptr = NonNull::without_provenance(0x1101usize.try_into().unwrap());
        assert_eq!(c.install(ptr), Err(ContextError::Misaligned));
        assert_eq!(c.request(), None);
    }
    assert!(Parent::marker(65536).is_none());
    for major in 0..=255 {
        if !matches!(major, READ | WRITE) {
            let original = ptr::without_provenance_mut(0x101f);
            let mut slot = MaybeUninit::new(original);
            assert!(Context::dispatch(major, &mut slot, Parent::Unrelated).is_none());
            // SAFETY: initialized above and dispatch leaves unrelated slots unchanged.
            assert_eq!(unsafe { slot.assume_init() }, original);
        }
    }
}

#[test]
fn stop_waits_for_dispatchers_and_drains_in_order() {
    let mut slots = [const { Slot::EMPTY }; 5];
    let mut q = Queue::new(&mut slots, 2.try_into().unwrap(), 142).unwrap();
    let a = q.post(1, 0, false).unwrap();
    let b = q.post(2, 0, false).unwrap();
    assert!(q.above_watermark(99));
    assert_eq!(q.post(3, 0, false), Err((INSUFFICIENT_RESOURCES, 3)));
    let c = q.post(3, 0, true).unwrap();
    assert_eq!(q.start(Some(a)), None);
    assert_eq!(q.start(None).unwrap().0, a);
    assert_eq!(q.start(None).unwrap().0, b);
    assert!(q.defer_completion(a));
    assert_eq!(q.next_retry(Some(a)), None);
    assert_eq!(q.cancel(a), None);
    assert_eq!(q.cancel(b), None);
    assert_eq!(q.finish(c), None);
    assert_eq!(q.expire(u64::MAX), None);
    assert_eq!(q.drain_one(), None);
    q.stop();
    assert_eq!(q.finish(b), None);
    assert_eq!(q.start(None), None);
    assert_eq!(q.next_retry(None), None);
    assert_eq!(q.post(4, 0, true), Err((CANCELLED, 4)));
    assert_eq!((q.pending(), q.processing(), q.retried()), (1, 1, 1));
    assert_eq!(q.drain_one(), Some(3));
    assert_eq!(q.drain_one(), Some(2));
    assert_eq!(q.drain_one(), Some(1));
    assert_eq!(q.drain_one(), None);
}

#[test]
fn late_reply_and_expiration() {
    let mut slots = [const { Slot::EMPTY }; 3];
    let mut q = Queue::new(&mut slots, 2.try_into().unwrap(), 1001).unwrap();
    let inf = q.post(0, 0, true).unwrap();
    let a = q.post(1, 1, false).unwrap();
    assert_eq!(q.expire(19_999_999), None);
    assert_eq!(q.expire(20_000_000), Some(1));
    assert_eq!(q.cancel(a), None);
    assert_eq!(q.cancel(inf), Some(0));
    for id in 0..10000 {
        let h = q.post(id, 100, false).unwrap();
        assert_eq!(q.start(None).unwrap().0, h);
        assert_eq!(q.finish(a), None);
        assert_eq!(q.finish(h), Some(id));
        assert_eq!(q.finish(h), None);
    }
}

fn write() -> Transfer {
    Transfer {
        op: Operation::Write,
        offset: 1 << 32,
        length: 65536,
        key: 0,
        flags: 0,
    }
}

#[test]
fn io_routes_and_boundaries() {
    let mut t = write();
    assert_eq!(t.route(false, false, 0, 0), Err(INVALID_DEVICE_REQUEST));
    assert_eq!(t.route(true, true, MDL_COMPLETE, 0), Ok(Route::CompleteMdl));
    assert_eq!(t.route(true, true, 0, 0), Err(INVALID_PARAMETER));
    assert_eq!(t.route(true, false, 0, CACHE_SUPPORTED), Ok(Route::Cached));
    assert_eq!(t.buffer(), Buffer::Process);
    t.length += 1;
    assert_eq!(t.buffer(), Buffer::ReadOnlyMapping);
    t.flags = NO_CACHE;
    assert_eq!(t.route(true, false, 0, CACHE_SUPPORTED), Ok(Route::Direct));
    t.flags = PAGING_IO;
    t.offset = u64::MAX;
    assert_eq!(
        t.route(true, false, 0, CACHE_SUPPORTED),
        Err(INVALID_PARAMETER)
    );
    t.flags = 0;
    assert_eq!(t.cached_range(100).unwrap(), 100..65637);
    assert_eq!(t.cached_range(i64::MAX as u64), Err(INVALID_PARAMETER));
    t.op = Operation::Read;
    assert_eq!(t.buffer(), Buffer::Process);
    t.offset = 90;
    assert_eq!(t.cached_range(100).unwrap(), 90..100);
    assert_eq!(t.cached_range(90), Err(END_OF_FILE));
    t.length = 0;
    assert_eq!(t.route(true, false, 0, CACHE_SUPPORTED), Ok(Route::Empty));
}

fn response(bytes: u32, status: Status) -> [u8; RESPONSE] {
    let mut v = [0; RESPONSE];
    v[2] = 128;
    v[4] = 6;
    v[8] = 17;
    v[16..20].copy_from_slice(&bytes.to_le_bytes());
    v[20..24].copy_from_slice(&status.0.to_le_bytes());
    v[40..48].copy_from_slice(&(1u64 << 34).to_le_bytes());
    v
}

#[test]
fn append_paging_and_short_io() {
    let mut t = write();
    let buf = response(4095, SUCCESS);
    let r = Reply::consume(&buf).unwrap().0;
    let normal = t.complete(&r, true, true).unwrap();
    assert_eq!(normal.current_offset, Some((1 << 32) + 4095));
    assert!(normal.modified);
    t.offset = u64::MAX;
    assert_eq!(
        t.complete(&r, true, true).unwrap().current_offset,
        Some(1 << 34)
    );
    t.offset = 0;
    t.flags = PAGING_IO;
    let nested = t.complete(&r, false, true).unwrap();
    assert_eq!(
        nested,
        Effects {
            bytes: 4095,
            current_offset: None,
            modified: false,
            new_size: None
        }
    );
    for (n, result, expected) in [
        (65537, SUCCESS, INTERNAL_ERROR),
        (12, PENDING, INTERNAL_ERROR),
        (0, POST, INTERNAL_ERROR),
        (0, Status(0x10000000), INTERNAL_ERROR),
        (40, CANCELLED, CANCELLED),
    ] {
        let data = response(n, result);
        let (r, _) = Reply::consume(&data).unwrap();
        assert_eq!(t.complete(&r, true, true), Err(expected));
    }
}

#[test]
fn checked_batches() {
    let mut batch = vec![0; 136];
    batch[..128].copy_from_slice(&response(4, SUCCESS));
    batch[2] = 129;
    batch[128] = 42;
    for n in 0..136 {
        assert!(Reply::consume(&batch[..n]).is_err());
    }
    batch.extend(response(7, SUCCESS));
    let (first, rest) = Reply::consume(&batch).unwrap();
    assert_eq!(first.data(0, 1).unwrap(), [42]);
    assert!(first.data(1, 1).is_err());
    let (second, rest) = Reply::consume(rest).unwrap();
    assert_eq!(second.information, 7);
    assert!(rest.is_empty());
    assert!(validate_buffers(0, 0, false).is_ok());
    assert!(validate_buffers(128, 0, true).is_ok());
    assert_eq!(validate_buffers(127, 0, false), Err(INVALID_PARAMETER));
    assert_eq!(validate_buffers(0, 16319, false), Err(BUFFER_TOO_SMALL));
    assert_eq!(validate_buffers(0, 65535, true), Err(BUFFER_TOO_SMALL));
}

#[test]
fn volume_params() {
    let mut v = vec![0xf000; V0];
    let p = Params::decode(&v, false).unwrap();
    assert_eq!((p.timeout_ms(), p.capacity()), (300000, 1000));
    assert_eq!(&p.bytes()[2..8], &[0, 2, 1, 0, 255, 0]);
    assert_eq!(p.bytes()[456], 31);
    assert_eq!(p.bytes()[37] & 16, 16);
    assert_eq!(p.bytes()[39] & 16, 16);
    assert!(Params::decode(&v, true).is_err());
    v.resize(CURRENT, 0xf000);
    v[0] = 0xf0f8;
    v[1] = 0xf001;
    v[24] = 0xf08e;
    v[32] = 0xf011;
    v[456] = 0xf001;
    for (i, u) in r"\server\share\".encode_utf16().enumerate() {
        v[40 + i * 2] |= u;
    }
    let p = Params::decode(&v, true).unwrap();
    assert_eq!(p.timeout_ms(), 142);
    assert_eq!(p.bytes()[460], 0);
    assert_eq!(p.bytes()[464], 17);
    assert_eq!(p.bytes()[66], 0);
    assert!(Params::decode(&v[..503], false).is_err());
    v[42] = 0xf05c;
    assert!(Params::decode(&v, true).is_err());
    v[2] = 0x0100;
    assert!(Params::decode(&v, false).is_err());
}

#[test]
fn completion_and_flush_status() {
    assert_eq!(POST.exit(), Exit::Post { best_effort: false });
    assert_eq!(BEST_EFFORT.exit(), Exit::Post { best_effort: true });
    assert_eq!(PENDING.exit(), Exit::HandedOff(PENDING));
    assert_eq!(Status(0x10000000).exit(), Exit::HandedOff(SUCCESS));
    assert_eq!(CANCELLED.information(42), 0);
    assert_eq!(BUFFER_OVERFLOW.information(42), 42);
    assert_eq!(SUCCESS.flush(CANCELLED), CANCELLED);
    assert_eq!(INTERNAL_ERROR.flush(CANCELLED), INTERNAL_ERROR);
}
