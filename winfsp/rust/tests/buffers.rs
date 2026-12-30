use std::cell::RefCell;
use winfsp_driver::{
    buffer::*,
    irp::{READ, WRITE},
    status::*,
};
#[derive(Debug)]
struct Token<'a>(&'a RefCell<Vec<u8>>, u8);
impl Drop for Token<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().push(self.1);
    }
}
const FAULT: Fault = Fault {
    status: Status(0xc0000005),
    expected: true,
};

#[test]
fn lock_directions_and_ownership() {
    assert_eq!(access(READ, 0), Some(Access::Write));
    assert_eq!(access(WRITE, 0), Some(Access::Read));
    assert_eq!(access(DIRECTORY_CONTROL, MDL), Some(Access::Write));
    assert_eq!(access(READ, MDL), None);
    assert_eq!(access(WRITE, MDL), None);
    let freed = RefCell::new(vec![]);
    let mut mdl = None;
    lock_for_worker(&mut mdl, READ, 0, 0, |_| panic!(), |_, _| panic!()).unwrap();
    assert_eq!(
        lock_for_worker(&mut mdl, READ, 0, 4096, |_| None, |_, _| panic!()),
        Err(INSUFFICIENT_RESOURCES)
    );
    assert_eq!(
        lock_for_worker(
            &mut mdl,
            READ,
            0,
            4096,
            |_| Some(Token(&freed, 1)),
            |_, _| Err(FAULT)
        ),
        Err(INVALID_USER_BUFFER)
    );
    assert!(mdl.is_none());
    assert_eq!(*freed.borrow(), [1]);
    lock_for_worker(
        &mut mdl,
        WRITE,
        0,
        4096,
        |_| Some(Token(&freed, 2)),
        |_, op| {
            assert_eq!(op, Access::Read);
            Ok(())
        },
    )
    .unwrap();
    lock_for_worker(&mut mdl, WRITE, 0, 4096, |_| panic!(), |_, _| panic!()).unwrap();
    assert_eq!(*freed.borrow(), [1]);
    drop(mdl);
    assert_eq!(*freed.borrow(), [1, 2]);
}

#[test]
fn release_in_the_mapping_process() {
    for attach in [false, true] {
        let freed = RefCell::new(vec![]);
        release_mapping(
            Token(&freed, 3),
            Token(&freed, 1),
            Token(&freed, 4),
            Token(&freed, 5),
            |_| attach.then(|| Token(&freed, 2)),
            |b, _| drop(b),
        );
        if attach {
            assert_eq!(*freed.borrow(), [1, 2, 3, 4, 5]);
        } else {
            assert_eq!(*freed.borrow(), [1, 3, 4, 5]);
        }
    }
}

#[test]
fn translation_and_cleanup() {
    let freed = RefCell::new(vec![]);
    assert_eq!(
        prepare_write(Ok(Token(&freed, 1)), |_| Err(FAULT)).unwrap_err(),
        INVALID_USER_BUFFER
    );
    assert_eq!(security_status(Err(FAULT)), INVALID_USER_BUFFER);
    assert_eq!(
        security_status(Err(Fault {
            expected: false,
            ..FAULT
        })),
        FAULT.status
    );
    assert_eq!(security_status(Ok(BUFFER_TOO_SMALL)), BUFFER_OVERFLOW);
    let mut io = IoStatus {
        status: SUCCESS,
        information: 1024,
    };
    assert_eq!(io.cache_copy(Ok(false)), PENDING);
    assert_eq!(io.cache_copy(Err(CANCELLED)), CANCELLED);
    assert_eq!(io.information, 0);
    let result = finish_mdl_write(
        Token(&freed, 3),
        |chain| Err((chain, CANCELLED)),
        |chain| {
            freed.borrow_mut().push(2);
            drop(chain)
        },
    );
    assert_eq!(result, CANCELLED);
    assert_eq!(*freed.borrow(), [1, 2, 3]);
    assert_eq!(finish_mdl_write((), |_| Ok(()), |_| panic!()), SUCCESS);
}
