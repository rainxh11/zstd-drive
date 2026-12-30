use winfsp_driver::nodes::*;
use winfsp_driver::status::*;

#[test]
fn cleaned_read_write_handles_stop_blocking_new_share_modes() {
    let mut node = Node::new(44);
    let shared = Open {
        access: 3,
        share: 3,
        delete_on_close: false,
    };
    let mut first = node.open(shared, 0, false).unwrap();
    let mut second = node.open(shared, 0, false).unwrap();
    node.cleanup(&mut first, false, 4096).unwrap();
    node.cleanup(&mut second, false, 4096).unwrap();
    // Cleaned FILE_OBJECTs can remain referenced after CloseHandle returns.
    let restricted = Open {
        access: 3,
        share: 1,
        delete_on_close: false,
    };
    let mut third = node.open(restricted, 0, false).unwrap();
    assert_eq!(node.open(shared, 0, false), Err(SHARING_VIOLATION));
    node.cleanup(&mut third, false, 4096).unwrap();
    node.close(&mut first, 4096).unwrap();
    node.close(&mut second, 4096).unwrap();
    node.close(&mut third, 4096).unwrap();
}

#[test]
fn shares_cleanup_and_close_preserve_index() {
    let mut n = Node::new(1);
    let mut a = n
        .open(
            Open {
                access: 1,
                share: 1,
                delete_on_close: false,
            },
            0,
            false,
        )
        .unwrap();
    assert_eq!(
        n.open(
            Open {
                access: 2,
                share: 7,
                delete_on_close: false
            },
            0,
            false
        ),
        Err(SHARING_VIOLATION)
    );
    let mut b = n
        .open(
            Open {
                access: 1,
                share: 1,
                delete_on_close: true,
            },
            0,
            false,
        )
        .unwrap();
    assert!(!n.cleanup(&mut b, false, 4096).unwrap().last_handle);
    assert!(n.indexed);
    assert_eq!(
        n.open(
            Open {
                access: 1,
                share: 7,
                delete_on_close: false
            },
            0,
            false
        ),
        Err(DELETE_PENDING)
    );
    let c = n.cleanup(&mut a, true, 4096).unwrap();
    assert!(c.delete && c.last_handle && !n.indexed);
    n.close(&mut a, 4096).unwrap();
    n.close(&mut b, 4096).unwrap();
    assert_eq!((n.active, n.opens, n.handles), (0, 0, 0));
}
#[test]
fn metadata_versions_overflow_and_resource_conflicts() {
    let mut n = Node::new(1);
    let info = FileInfo {
        file_size: 4097,
        ..FileInfo::default()
    };
    n.set_info(info, 4096, 100, true).unwrap();
    assert_eq!(n.info.allocation_size, 8192);
    assert_eq!(n.valid_info(99), Some(n.info));
    assert_eq!(n.valid_info(100), None);
    assert!(!n.try_set_info(0, info, 4096, 100).unwrap());
    let before = n.info;
    assert_eq!(
        n.set_info(
            FileInfo {
                file_size: u64::MAX,
                ..info
            },
            4096,
            100,
            false
        ),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(n.info, before);
    let mut slots = [None; 2];
    let mut r = Resource::new(&mut slots);
    r.acquire(1, Mode::Exclusive).unwrap();
    assert_eq!(r.acquire(2, Mode::Shared), Err(FILE_LOCK_CONFLICT));
    r.downgrade(1).unwrap();
    r.acquire(2, Mode::Shared).unwrap();
    r.release(1).unwrap();
    r.release(2).unwrap();
}
#[test]
fn cache_retains_invalidated_borrow_until_release() {
    let mut slots = [CacheSlot::EMPTY, CacheSlot::EMPTY];
    let mut c = MetaCache::new(&mut slots, 1).unwrap();
    let a = c.insert(10, 100).unwrap();
    assert_eq!(c.reference(a), Some(&10));
    let b = c.insert(20, 200).unwrap();
    assert_eq!(c.reference(a), None);
    assert_eq!(c.reference(b), Some(&20));
    assert_eq!(c.insert(30, 300), Err((INSUFFICIENT_RESOURCES, 30)));
    assert!(c.release(a));
    c.expire(200);
    assert_eq!(c.reference(b), None);
    assert!(c.release(b));
    assert!(c.insert(30, 300).is_ok());
}
#[test]
fn byte_ranges_and_context_rename() {
    let mut slots = [None; 3];
    let mut l = ByteLocks::new(&mut slots);
    l.lock(1, 1, 10, 10, false).unwrap();
    l.lock(2, 1, 15, 5, false).unwrap();
    assert_eq!(l.lock(3, 0, 19, 1, true), Err(FILE_LOCK_CONFLICT));
    assert!(l.permits(1, 1, 10, 1, false));
    assert!(!l.permits(1, 1, 15, 1, true));
    assert_eq!(l.unlock(1, 1, 10, 9), Err(RANGE_NOT_LOCKED));
    l.unlock_all(2, None);
    l.unlock(1, 1, 10, 10).unwrap();
    let mut slots = [ContextSlot::EMPTY, ContextSlot::EMPTY];
    let mut t = ContextTable::new(&mut slots);
    t.insert("a", 1).unwrap();
    t.insert("b", 2).unwrap();
    assert_eq!(t.rename(&"a", "b"), Err("b"));
    assert_eq!(t.rename(&"a", "c"), Ok("a"));
    assert_eq!(t.remove(&"c"), Some(("c", 1)));
}

#[test]
fn attribute_only_open_does_not_deny_data_sharing() {
    let mut n = Node::new(9);
    let mut attribute = n
        .open(
            Open {
                access: 0,
                share: 0,
                delete_on_close: false,
            },
            0,
            false,
        )
        .unwrap();
    let mut data = n
        .open(
            Open {
                access: 1,
                share: 7,
                delete_on_close: false,
            },
            0,
            false,
        )
        .unwrap();
    n.cleanup(&mut attribute, false, 4096).unwrap();
    n.close(&mut attribute, 4096).unwrap();
    n.cleanup(&mut data, false, 4096).unwrap();
    n.close(&mut data, 4096).unwrap();
}

#[test]
fn cleanup_is_planned_before_removing_shares_and_rejects_other_node() {
    let mut n = Node::new(1);
    let mut other = Node::new(2);
    let mut h = n
        .open(
            Open {
                access: 4,
                share: 7,
                delete_on_close: true,
            },
            0,
            false,
        )
        .unwrap();
    assert_eq!(other.cleanup(&mut h, false, 4096), Err(INVALID_PARAMETER));
    let plan = n.prepare_cleanup(&h, false, false).unwrap();
    assert!(plan.delete && plan.last_handle);
    assert_eq!(n.handles, 1);
    assert_eq!(
        n.open(
            Open {
                access: 1,
                share: 7,
                delete_on_close: false
            },
            0,
            false
        ),
        Err(DELETE_PENDING)
    );
    n.cleanup(&mut h, true, 4096).unwrap();
    n.close(&mut h, 4096).unwrap();
}

#[test]
fn delete_share_check_tracks_only_live_share_access() {
    let mut node = Node::new(44);
    let mut first = node
        .open(
            Open {
                access: 1,
                share: 7,
                delete_on_close: false,
            },
            0,
            false,
        )
        .unwrap();
    let mut second = node
        .open(
            Open {
                access: 1,
                share: 3,
                delete_on_close: false,
            },
            0,
            false,
        )
        .unwrap();
    assert!(!node.all_share_delete());
    node.cleanup(&mut second, false, 4096).unwrap();
    assert!(node.all_share_delete());
    node.close(&mut second, 4096).unwrap();
    node.cleanup(&mut first, false, 4096).unwrap();
    node.close(&mut first, 4096).unwrap();
}
#[test]
fn cross_stream_delete_sharing_tracks_open_and_cleanup() {
    use winfsp_driver::nodes::{CrossShare, Open, SHARING_VIOLATION};
    let mut shares = CrossShare::default();
    let main_delete = Open {
        access: 4,
        share: 7,
        delete_on_close: false,
    };
    let blocked_stream = Open {
        access: 1,
        share: 3,
        delete_on_close: false,
    };
    let allowed_stream = Open {
        access: 1,
        share: 7,
        delete_on_close: false,
    };
    shares.check(false, main_delete).unwrap();
    shares.opened(false, main_delete);
    assert_eq!(shares.check(true, blocked_stream), Err(SHARING_VIOLATION));
    shares.check(true, allowed_stream).unwrap();
    shares.cleaned(false, main_delete);
    shares.check(true, blocked_stream).unwrap();
    shares.opened(true, blocked_stream);
    assert!(!shares.streams_share_delete());
    assert_eq!(shares.check(false, main_delete), Err(SHARING_VIOLATION));
    shares.cleaned(true, blocked_stream);
    assert!(shares.streams_share_delete());
    shares.check(false, main_delete).unwrap();
}
