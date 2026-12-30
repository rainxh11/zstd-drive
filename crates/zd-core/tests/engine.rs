use StoreError::*;
use std::path::PathBuf;
use zd_core::*;
fn setup() -> (tempfile::TempDir, PathBuf, Engine) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("test.zdrive");
    Store::format(&p, b"test", 6 << 30, 65536, 3).unwrap();
    let e = Engine::mount(&p, b"test").unwrap();
    (d, p, e)
}
fn bytes(e: &Engine, id: NodeId, off: u64, len: usize) -> Vec<u8> {
    let mut b = vec![123; len];
    let n = read(e.db(), &e.store().volume, id, off, &mut b).unwrap();
    b.truncate(n);
    b
}
#[test]
fn ranges_and_quota() {
    let (_d, p, mut e) = setup();
    assert!(matches!(Store::open(&p, None), Err(Busy)));
    assert!(Store::format(&p, b"test", 1, 65536, 3).is_err());
    let id = e.create("DATA", false, 0).unwrap();
    e.write(id, Some(0), &vec![2; 65000], false).unwrap();
    e.write(id, Some(64512), &[7; 4096], false).unwrap();
    assert_eq!(e.used(), 68608);
    assert_eq!(bytes(&e, id, 64511, 4097), [&[2][..], &[7; 4096]].concat());
    e.truncate(id, 65000, None).unwrap();
    e.truncate(id, 5 << 30, None).unwrap();
    assert_eq!(bytes(&e, id, 65000, 5555), vec![0; 5555]);
    assert_eq!(e.write(id, Some((5 << 30) - 1), b"xyz", true).unwrap(), 1);
    assert!(matches!(e.write(id, Some(6 << 30), b"x", false), Err(Full)));
    assert!(matches!(
        e.write(id, Some(u64::MAX), b"x", false),
        Err(Invalid)
    ));
    assert_eq!(e.store().check(true).unwrap().chunks, 2);
    e.shutdown().unwrap();
    let e = Engine::mount(&p, b"test").unwrap();
    assert!(e.store().volume.clean);
    assert_eq!(bytes(&e, id, (5 << 30) - 1, 2), b"x");
    e.shutdown().unwrap()
}
#[test]
fn namespace() {
    let (_d, p, mut e) = setup();
    e.clock = || 1234;
    let dir = e.create("É", true, 0).unwrap();
    let a = e.create("é\\مرحبا", false, 0).unwrap();
    assert_eq!(node(e.db(), a).unwrap().times, [1234; 4]);
    assert!(matches!(e.create("é", false, 0), Err(Exists)));
    assert!(matches!(e.create("f\\x", false, 0), Err(Path)));
    assert!(matches!(e.rename(dir, "é\\loop", true), Err(Denied)));
    assert!(matches!(e.unlink(dir), Err(NotEmpty)));
    for invalid in ["..", "a:ads", "abc ", "NUL.bin", "Com1", "x.", "a/b", "a?"] {
        assert!(e.create(invalid, false, 0).is_err())
    }
    let old = e.create("Old", false, 0).unwrap();
    e.write(old, None, b"previous", false).unwrap();
    let h = e.register(old).unwrap();
    e.rename(a, "OLD", true).unwrap();
    assert_eq!(lookup(e.db(), "old").unwrap(), a);
    assert_eq!(bytes(&e, old, 0, 10), b"previous");
    assert_eq!(e.used(), 8);
    e.release(h).unwrap();
    assert_eq!(e.used(), 0);
    e.rename(a, "Old", false).unwrap();
    assert_eq!(entry(e.db(), a).unwrap().1, "Old");
    e.unlink(dir).unwrap();
    assert_eq!(list(e.db(), ROOT, "", 20).unwrap().len(), 1);
    let _open = e.register(a).unwrap();
    e.unlink(a).unwrap();
    drop(e);
    let mut e = Engine::mount(&p, b"test").unwrap();
    assert!(!e.store().volume.clean);
    assert_eq!(e.store().check(true).unwrap().nodes, 1);
    assert!(e.create("new", false, 0).unwrap().0 > old.0);
}
#[test]
fn model() {
    let (_d, p, mut e) = setup();
    let id = e.create("x", false, 0).unwrap();
    let mut mem = Vec::new();
    let mut seed = 47u64;
    for i in 0..150 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let off = (seed >> 32) as usize % 180000;
        if i % 5 == 0 {
            e.truncate(id, off as u64, None).unwrap();
            mem.resize(off, 0)
        } else {
            let off = if i % 3 == 0 { mem.len() } else { off };
            let data = vec![i; 1 + (seed as usize % 12000)];
            mem.resize(mem.len().max(off + data.len()), 0);
            mem[off..off + data.len()].copy_from_slice(&data);
            e.write(id, (i % 3 != 0).then_some(off as u64), &data, false)
                .unwrap();
        }
        if i % 11 == 0 {
            e.shutdown().unwrap();
            e = Engine::mount(&p, b"test").unwrap()
        }
        assert_eq!(bytes(&e, id, 0, mem.len() + 1), mem, "step {i}");
    }
}
#[test]
#[cfg(debug_assertions)]
fn rollback() {
    let (_d, _p, mut e) = setup();
    let id = e.create("a", false, 0).unwrap();
    e.write(id, None, b"fixed", false).unwrap();
    for point in [
        Point::BeforeChunk,
        Point::AfterChunk,
        Point::BeforeEof,
        Point::AfterEof,
        Point::BeforeCommit,
        Point::BeforeRename,
        Point::AfterRename,
    ] {
        e.hooks.fault = Some(Box::new(
            move |at| if at == point { Err(Full) } else { Ok(()) },
        ));
        if matches!(point, Point::BeforeRename | Point::AfterRename) {
            assert!(matches!(e.rename(id, "b", false), Err(Full)))
        } else {
            assert!(matches!(
                e.write(id, Some(1), &vec![4; 70000], false),
                Err(Full)
            ))
        }
        assert_eq!(lookup(e.db(), "a").unwrap(), id);
        assert_eq!(bytes(&e, id, 0, 20), b"fixed");
        assert_eq!(e.used(), 5);
        e.store().check(true).unwrap();
    }
}

#[test]
fn corrupt_payload_and_index_fail_closed() {
    let (_d, p, mut e) = setup();
    e.raw = true;
    let id = e.create("d", false, 0).unwrap();
    e.write(id, None, &[0x65; 65536], false).unwrap();
    drop(e);
    let mut bytes = std::fs::read(&p).unwrap();
    let offset = bytes.windows(512).position(|w| w == [0x65; 512]).unwrap();
    bytes[offset] ^= 0x80;
    std::fs::write(&p, &bytes).unwrap();
    let s = Store::open(&p, None).unwrap();
    assert!(matches!(s.check(true), Err(Damage(_, 0))));
    assert!(matches!(
        read(&s.db, &s.volume, id, 0, &mut [0; 3]),
        Err(Damage(_, 0))
    ));
    drop(s);
    assert!(matches!(Engine::mount(&p, b"test"), Err(Damage(_, 0))));
    bytes[offset] ^= 0x80;
    for at in [37, 4096 + 20, 8192 + 20, 65536] {
        bytes[at] ^= 1;
        std::fs::write(&p, &bytes).unwrap();
        assert!(Store::open(&p, None).is_err(), "corrupt page at {at}");
        bytes[at] ^= 1;
    }
    bytes[7] = 99;
    std::fs::write(&p, &bytes).unwrap();
    assert!(matches!(Store::open(&p, None), Err(Version)));
}
#[test]
fn reject_wrong_owner_and_mount_identity_without_writes() {
    let (_d, p, e) = setup();
    let uuid = e.store().volume.uuid.to_string();
    e.shutdown().unwrap();
    let before = std::fs::read(&p).unwrap();
    assert!(matches!(Engine::mount(&p, b"different"), Err(Denied)));
    assert!(matches!(
        Engine::mount_checked(&p, b"test", "wrong"),
        Err(Denied)
    ));
    assert_eq!(std::fs::read(&p).unwrap(), before);
    Engine::mount_checked(&p, b"test", &uuid)
        .unwrap()
        .shutdown()
        .unwrap();
}
#[cfg(debug_assertions)]
#[test]
fn cleanup_failure_preserves_entry_and_blocks_new_writes() {
    let (_d, p, mut e) = setup();
    let id = e.create("keep", false, 0).unwrap();
    e.write(id, None, b"keep", false).unwrap();
    can_delete(e.db(), id).unwrap();
    e.arm(2, 1);
    assert!(e.unlink(id).is_err());
    assert!(matches!(e.create("later", false, 0), Err(Latched)));
    assert!(matches!(e.shutdown(), Err(Latched)));
    let e = Engine::mount(&p, b"test").unwrap();
    assert_eq!(bytes(&e, lookup(e.db(), "keep").unwrap(), 0, 4), b"keep");
}
#[test]
fn metadata_rollover_does_not_reuse_ids_or_lose_blocks() {
    let (_d, p, mut e) = setup();
    let a = e.create("a", false, 0).unwrap();
    let b = e.create("b", false, 0).unwrap();
    e.write(a, None, b"persist", false).unwrap();
    e.unlink(b).unwrap();
    for i in 0..520 {
        e.write(a, Some(131072), &[i as u8; 16], false).unwrap();
    }
    drop(e);
    let mut e = Engine::mount(&p, b"test").unwrap();
    assert_eq!(bytes(&e, a, 0, 7), b"persist");
    assert_eq!(bytes(&e, a, 131072, 16), [7; 16]);
    assert!(e.create("c", false, 0).unwrap().0 > b.0);
    e.shutdown().unwrap();
}
#[test]
fn ready_writes_share_one_atomic_commit() {
    let (_dir, path, mut e) = setup();
    let a = e.create("first", false, 0).unwrap();
    let b = e.create("second", false, 0).unwrap();
    e.write(a, None, b"x", false).unwrap();
    let one = WriteRequest {
        id: a,
        offset: None,
        data: b"abc",
        constrained: false,
    };
    let two = WriteRequest {
        id: b,
        offset: Some(65535),
        data: b"def",
        constrained: false,
    };
    assert!(matches!(e.write_group(&[one, one]), Err(Invalid)));
    let large = vec![3; 1 << 20];
    assert!(matches!(
        e.write_group(&[
            one,
            WriteRequest {
                data: &large,
                ..two
            }
        ]),
        Err(Invalid)
    ));
    assert!(matches!(
        e.write_group(&[
            one,
            WriteRequest {
                offset: Some(6 << 30),
                ..two
            }
        ]),
        Err(Full)
    ));
    assert_eq!(e.used(), 1);
    assert_eq!(bytes(&e, a, 0, 8), b"x");
    assert!(bytes(&e, b, 0, 8).is_empty());
    #[cfg(debug_assertions)]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let visits = AtomicUsize::new(0);
        e.hooks.fault = Some(Box::new(move |point| {
            if point == Point::AfterEof && visits.fetch_add(1, Ordering::Relaxed) == 1 {
                return Err(Denied);
            }
            Ok(())
        }));
        assert!(matches!(e.write_group(&[one, two]), Err(Denied)));
        assert_eq!(e.used(), 1);
        assert_eq!(bytes(&e, a, 0, 8), b"x");
        assert!(bytes(&e, b, 0, 8).is_empty());
        e.hooks.fault = None;
    }
    assert_eq!(e.write_group(&[one, two]).unwrap(), vec![3, 3]);
    e.flush().unwrap();
    e.shutdown().unwrap();
    let e = Engine::mount(&path, b"test").unwrap();
    assert_eq!(e.used(), 65542);
    assert_eq!(bytes(&e, a, 0, 8), b"xabc");
    assert_eq!(bytes(&e, b, 65534, 8), b"\0def");
    e.shutdown().unwrap();
}

#[test]
fn interrupted_append_and_copied_volume_recover_on_mount() {
    use std::io::Write;
    let (_d, p, mut e) = setup();
    let id = e.create("live", false, 0).unwrap();
    e.write(id, None, b"survivor", false).unwrap();
    drop(e);
    let copy = p.with_extension("copy");
    std::fs::write(&copy, std::fs::read(&p).unwrap()).unwrap();
    let before = copy.metadata().unwrap().len();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&copy)
        .unwrap();
    f.write_all(&vec![7; 2 << 20]).unwrap();
    f.sync_all().unwrap();
    drop(f);
    let mut engine = Engine::mount(&copy, b"test").unwrap();
    assert!(!engine.store().volume.clean);
    assert!(copy.metadata().unwrap().len() < before + 65536);
    assert_eq!(bytes(&engine, id, 0, 8), b"survivor");
    engine.write(id, Some(10000), b"next", false).unwrap();
    engine.shutdown().unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        assert_ne!(copy.metadata().unwrap().file_attributes() & 0x200, 0);
    }
    let engine = Engine::mount(&copy, b"test").unwrap();
    assert_eq!(bytes(&engine, id, 10000, 4), b"next");
    engine.shutdown().unwrap();
}

#[test]
fn multi_record_snapshot_replays_names_and_last_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("segments.zdrive");
    Store::format(&path, b"fixture", 1 << 30, 65536, 3).unwrap();
    let mut s = Store::open(&path, Some(b"fixture")).unwrap();
    let mut b = Batch::default();
    for i in 2..=8210 {
        b.set(Node {
            id: NodeId(i),
            dir: false,
            eof: 0,
            attrs: 32,
            generation: 1,
            times: [0; 4],
            orphan: false,
            link: Some((ROOT, format!("name{i}"))),
        });
    }
    s.commit(b, false, &Hooks::default()).unwrap();
    s.commit(Batch::default(), true, &Hooks::default()).unwrap();
    drop(s);
    let mut e = Engine::mount(&path, b"fixture").unwrap();
    assert_eq!(e.store().check(true).unwrap().nodes, 8210);
    for i in [2, 8192, 8193, 8210] {
        assert_eq!(lookup(e.db(), &format!("NAME{i}")).unwrap().0, i);
    }
    assert_eq!(e.create("new", false, 0).unwrap().0, 8211);
    e.shutdown().unwrap();
}

#[test]
#[cfg(debug_assertions)]
fn recover_committed_large_cut_before_reclaim() {
    let (_d, p, mut e) = setup();
    e.raw = true;
    let file = e.create("file", false, 0).unwrap();
    let other = e.create("neighbor", false, 0).unwrap();
    e.write(file, None, &vec![13; 4 << 20], false).unwrap();
    e.write(other, None, &[7; 8192], false).unwrap();
    e.hooks.fault = Some(Box::new(|at| {
        if at == Point::RootDurable {
            Err(Latched)
        } else {
            Ok(())
        }
    }));
    assert!(matches!(e.truncate(file, 65537, None), Err(Latched)));
    assert!(matches!(e.healthy(), Err(Latched)));
    drop(e);
    let mut e = Engine::mount(&p, b"test").unwrap();
    assert_eq!(e.used(), 65537 + 8192);
    assert_eq!(bytes(&e, file, 0, 65538), vec![13; 65537]);
    e.truncate(file, 4 << 20, None).unwrap();
    assert_eq!(bytes(&e, file, 65537, 1 << 20), vec![0; 1 << 20]);
    assert_eq!(bytes(&e, other, 0, 8192), vec![7; 8192]);
    e.shutdown().unwrap();
}
#[test]
fn pinned_snapshot_survives_eviction_and_delete() {
    let (_dir, _path, mut e) = setup();
    let id = e.create("old", false, 0).unwrap();
    let data = vec![91; 1 << 20];
    for _ in 0..129 {
        e.write(id, None, &data, false).unwrap();
    }
    let mut pin = None;
    let mut page = vec![0; 65536];
    read_observed(e.db(), &e.store().volume, id, 0, &mut page, |f, b| {
        pin = Some((f, b))
    })
    .unwrap();
    let (frame, original) = pin.unwrap();
    for i in 1..=2048 {
        assert_eq!(bytes(&e, id, i * 65536, 1), [91]);
    }
    assert_eq!(std::sync::Arc::strong_count(&original), 1);
    e.unlink(id).unwrap();
    let other = e.create("old", false, 0).unwrap();
    assert_ne!(id, other);
    e.write(other, None, &[5], false).unwrap();
    assert_eq!(bytes(&e, other, 0, 1), [5]);
    assert_eq!(
        frame.decode(&e.store().volume, id, 0).unwrap(),
        original.as_ref()
    );
    e.shutdown().unwrap();
}

#[test]
fn shrink_only_closed_and_clean_preserves_volume_and_packs_holes() {
    let (_d, p, mut e) = setup();
    let uuid = e.store().volume.uuid;
    let remove = e.create("discard", false, 0).unwrap();
    let keep = e.create("keep", false, 0).unwrap();
    let mut bytes = vec![0u8; 65536];
    let mut seed = 317u32;
    for byte in &mut bytes {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *byte = seed as u8;
    }
    e.write(remove, Some(0), &bytes, false).unwrap();
    e.write(keep, Some(0), &bytes, false).unwrap();
    e.write(keep, Some(1 << 30), b"compressed tail", false)
        .unwrap();
    e.unlink(remove).unwrap();
    assert!(matches!(
        Store::shrink(&p, b"test", uuid, |_| {}),
        Err(Busy)
    ));
    e.shutdown().unwrap();
    let before = std::fs::metadata(&p).unwrap().len();
    let original = std::fs::read(&p).unwrap();
    assert!(matches!(
        Store::shrink(&p, b"other", uuid, |_| {}),
        Err(Denied)
    ));
    assert!(matches!(
        Store::shrink(&p, b"test", Default::default(), |_| {}),
        Err(Invalid)
    ));
    assert_eq!(original, std::fs::read(&p).unwrap());
    let mut progress = vec![];
    Store::shrink(&p, b"test", uuid, |n| progress.push(n)).unwrap();
    assert_eq!(progress.first(), Some(&0));
    assert_eq!(progress.last(), Some(&100));
    assert!(progress.windows(2).all(|w| w[0] < w[1]));
    let packed = std::fs::metadata(&p).unwrap().len();
    assert!(packed < before);
    Store::shrink(&p, b"test", uuid, |_| {}).unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().len(), packed);
    let s = Store::open(&p, None).unwrap();
    assert_eq!(s.volume.uuid, uuid);
    assert_eq!(s.volume.quota, 6 << 30);
    assert!(s.volume.clean);
    assert_eq!(s.check(true).unwrap().logical, (1 << 30) + 15);
    assert_eq!(s.db.load(&s.volume, keep, 0).unwrap(), bytes);
    assert_eq!(
        &s.db.load(&s.volume, keep, 1 << 14).unwrap()[..15],
        b"compressed tail"
    );
    drop(s);
    drop(Engine::mount(&p, b"test").unwrap());
    assert!(matches!(
        Store::shrink(&p, b"test", uuid, |_| {}),
        Err(Latched)
    ));
}

#[test]
fn interrupted_shrink_keeps_a_readable_root_during_both_moves() {
    for cutoff in [45, 77] {
        let (_d, path, mut e) = setup();
        let uuid = e.store().volume.uuid;
        let first = e.create("first", false, 0).unwrap();
        let discard = e.create("discard", false, 0).unwrap();
        let last = e.create("last", false, 0).unwrap();
        let mut data = vec![0; 65536];
        for i in 0..24u8 {
            data.fill(i + 1);
            let id = if i < 8 {
                first
            } else if i < 16 {
                discard
            } else {
                last
            };
            e.write(id, None, &data, false).unwrap();
        }
        e.unlink(discard).unwrap();
        e.shutdown().unwrap();
        let stopped = std::panic::catch_unwind(|| {
            Store::shrink(&path, b"test", uuid, |n| assert!(n < cutoff)).unwrap();
        });
        assert!(stopped.is_err());
        let s = Store::open(&path, None).unwrap();
        assert!(s.volume.clean);
        assert_eq!(s.check(true).unwrap().chunks, 16);
        for i in 0..8 {
            assert_eq!(
                s.db.load(&s.volume, first, i).unwrap(),
                vec![i as u8 + 1; 65536]
            );
            assert_eq!(
                s.db.load(&s.volume, last, i).unwrap(),
                vec![i as u8 + 17; 65536]
            );
        }
        drop(s);
        Store::shrink(&path, b"test", uuid, |_| {}).unwrap();
        let s = Store::open(&path, None).unwrap();
        assert_eq!(s.check(true).unwrap().chunks, 16);
        assert!(std::fs::metadata(&path).unwrap().len() < 131072);
    }
}
