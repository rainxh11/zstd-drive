use std::{
    sync::{
        Barrier, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread,
};
use winfsp_driver::{device::*, ioq::*, status::*, transaction::*, transfer::*, wire::*};

#[test]
fn one_timer_and_no_resurrection() {
    let mut d = Lifetime::default();
    let owner = Owner::init(&mut d);
    let d = owner.lifetime();
    let all = Barrier::new(9);
    let winners = AtomicU32::new(0);
    thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                let r = d.reference().unwrap();
                all.wait();
                let work = d.begin_expiration();
                if work.is_some() {
                    winners.fetch_add(1, Ordering::Relaxed);
                }
                all.wait();
                all.wait();
                drop(r);
                drop(work);
            });
        }
        all.wait();
        drop(owner);
        all.wait();
        assert_eq!(winners.load(Ordering::Relaxed), 1);
        assert!(!d.take_delete());
        all.wait();
    });
    assert!(d.reference().is_none());
    assert!(d.begin_expiration().is_none());
    assert!(d.take_delete());
    assert!(!d.take_delete());
}

#[test]
fn timer_sentinels() {
    assert!(!Expiry::from_ms(1234, 0).valid(0));
    let infinity = Expiry::from_ms(1234, u32::MAX);
    assert!(infinity.valid(u64::MAX));
    assert!(!infinity.valid_for_sweep(u64::MAX));
    let t = Expiry::from_ms(51, 2);
    assert!(t.valid(20050));
    assert!(!t.valid(20051));
}

#[test]
fn cancellation_and_reply_ownership() {
    const N: usize = 2048;
    let mut slots: Vec<_> = std::iter::repeat_with(|| Slot::EMPTY).take(N).collect();
    let mut q = Queue::new(&mut slots, (N as u32).try_into().unwrap(), 1000).unwrap();
    let ids: Vec<_> = (0..N).map(|i| q.post(i, 0, false).unwrap()).collect();
    let completed: Vec<_> = (0..N).map(|_| AtomicU32::new(0)).collect();
    let finish = |id: usize| assert_eq!(completed[id].fetch_add(1, Ordering::Relaxed), 0);
    let mut queue = Mutex::new(q);
    let start = Barrier::new(8);
    thread::scope(|s| {
        for lane in 0..8 {
            let (ids, queue, start) = (&ids, &queue, &start);
            s.spawn(move || {
                start.wait();
                for k in 0..N {
                    let h = ids[(k * 37 + lane) % N];
                    let owned = match lane {
                        0 | 1 => queue.lock().unwrap().cancel(h),
                        2 => queue.lock().unwrap().expire(11_000_000),
                        3..=5 => {
                            let next = queue.lock().unwrap().start(None).map(|(id, _)| id);
                            thread::yield_now();
                            next.and_then(|hint| queue.lock().unwrap().finish(hint))
                        }
                        6 => {
                            let mut q = queue.lock().unwrap();
                            if let Some((hint, _)) = q.start(None) {
                                assert!(q.defer_completion(hint));
                            }
                            q.next_retry(None)
                        }
                        _ => {
                            if k == N / 2 {
                                queue.lock().unwrap().stop();
                            }
                            queue.lock().unwrap().finish(h)
                        }
                    };
                    if let Some(id) = owned {
                        finish(id);
                    }
                }
            });
        }
    });
    let q = queue.get_mut().unwrap();
    while let Some(id) = q.drain_one() {
        finish(id);
    }
    assert!(completed.iter().all(|v| v.load(Ordering::Relaxed) == 1));
}

#[test]
fn batch_traffic() {
    let mut slots = [const { Slot::EMPTY }; 64];
    let mut q = Queue::new(&mut slots, 64.try_into().unwrap(), 300_000).unwrap();
    let mut out = vec![0x55; BATCH_MIN];
    let mut replies = vec![0; RESPONSE * 65];
    for pass in 0..512u64 {
        for i in 0..64 {
            let op = if i % 2 == 0 {
                Operation::Read
            } else {
                Operation::Write
            };
            let t = Transfer {
                op,
                offset: (pass * 64 + i) * 1048576,
                length: 65535,
                key: 0,
                flags: PAGING_IO,
            };
            let p =
                Prepared::new(i, t, (23, 37), 0x10000u64.try_into().unwrap(), true, false).unwrap();
            assert!(q.post(p, 0, false).is_ok());
        }
        let invalid = Transfer {
            op: Operation::Write,
            offset: u64::MAX,
            length: 12,
            key: 0,
            flags: PAGING_IO,
        };
        assert!(matches!(
            Prepared::new(91, invalid, (1, 2), 1u64.try_into().unwrap(), false, true),
            Err((INVALID_PARAMETER, 91))
        ));
        assert_eq!(
            produce(&mut q, &mut out[..BATCH_MIN - 1], true),
            Err(BUFFER_TOO_SMALL)
        );
        let written = produce(&mut q, &mut out, true).unwrap();
        assert_eq!(written, 64 * REQUEST);
        assert_eq!(q.processing(), 64);
        // Unknown zero hint first, then valid replies in reverse order.
        replies[2] = 128;
        for (i, row) in out[..written].as_chunks::<REQUEST>().0.iter().enumerate() {
            let offset = (64 - i) * RESPONSE;
            let reply = &mut replies[offset..offset + RESPONSE];
            reply[2] = 128;
            reply[4..16].copy_from_slice(&row[4..16]);
            reply[16..20].copy_from_slice(&65535u32.to_le_bytes());
        }
        let mut rest = replies.as_slice();
        let mut count = 0;
        while !rest.is_empty() {
            let (r, tail) = Reply::consume(rest).unwrap();
            if let Some(done) = complete(&mut q, &r) {
                assert_eq!(done.owner, 63 - count);
                assert_eq!(done.effects.unwrap().bytes, 65535);
                assert!(complete(&mut q, &r).is_none());
                count += 1;
            }
            rest = tail;
        }
        assert_eq!(count, 64);
        assert_eq!(q.processing(), 0);
    }
}
