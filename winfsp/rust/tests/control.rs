use winfsp_driver::{control::*, status::*};

#[test]
fn routes_bound_control_and_internal_calls() {
    assert_eq!(
        control_fsctl(0, STOP0, true),
        Ok(Action::Stop { cancel: false })
    );
    assert_eq!(control_fsctl(0, STOP, false), Err(INVALID_DEVICE_REQUEST));
    assert_eq!(control_ioctl(IO_TRANSACT, true), Ok(Action::Transact));
    assert_eq!(
        validate_transaction(TRANSACT_INTERNAL, false, 0, 0),
        Err(INVALID_DEVICE_REQUEST)
    );
    assert_eq!(
        validate_transaction(TRANSACT_BATCH, true, 0, 16320),
        Err(BUFFER_TOO_SMALL)
    );
}
#[test]
fn mountdev_reports_required_length_and_state() {
    let mut out = [0xff; 18];
    assert_eq!(
        mountdev_reply(&[7; 16], &mut out[..3]).status,
        BUFFER_TOO_SMALL
    );
    assert_eq!(
        mountdev_reply(&[7; 16], &mut out[..4]),
        Completion {
            status: BUFFER_OVERFLOW,
            information: 4
        }
    );
    assert_eq!(&out[..4], &[16, 0, 0, 0]);
    assert_eq!(mountdev_reply(&[7; 16], &mut out).information, 18);
    let mut m = MountDevice::default();
    assert_eq!(m.make(false, [7; 16]), Ok(()));
    assert_eq!(m.make(false, [8; 16]), Err(TOO_LATE));
    assert_eq!(m.make(true, [8; 16]), Err(ACCESS_DENIED));
    assert_eq!(m.purge_on_delete(), Some(&[7; 16]));
}
#[test]
fn storage_and_control_validation() {
    let mut out = [0; 28];
    assert_eq!(storage_alignment(0, 4096, &mut out[..8]).information, 8);
    assert_eq!(storage_alignment(0, 4096, &mut out).information, 28);
    assert_eq!(u32::from_le_bytes(out[16..20].try_into().unwrap()), 4096);
    assert_eq!(
        forward_device_control(true, false, 0x80002000, true, 4096, 4096),
        Ok(())
    );
    assert_eq!(
        forward_device_control(true, false, 0x80002001, true, 0, 0),
        Err(INVALID_DEVICE_REQUEST)
    );
    assert_eq!(
        forward_device_control(true, false, 0x80002000, true, 4097, 0),
        Err(INVALID_BUFFER_SIZE)
    );
}
#[test]
fn network_class_and_longest_volume_prefix() {
    let a: Vec<u16> = "\\Server\\One".encode_utf16().collect();
    let b: Vec<u16> = "\\Server\\Two".encode_utf16().collect();
    let p: Vec<u16> = "\\server\\two\\file".encode_utf16().collect();
    let eq = |a: &[u16], b: &[u16]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(&x, &y)| (x as u8).eq_ignore_ascii_case(&(y as u8)))
    };
    let entries = [
        Prefix {
            name: &a,
            volume: 1,
        },
        Prefix {
            name: &b,
            volume: 2,
        },
    ];
    assert_eq!(find_volume(&entries, &p, eq), Some(&2));
    assert_eq!(query_path(&entries, &p, true, eq), Ok(14));
    assert_eq!(validate_registration(&entries, &b, eq), Err(NAME_COLLISION));
}
#[test]
fn volume_name_and_stop() {
    let mut out = [0; 512];
    assert_eq!(volume_name(&[65], &[92, 66], true, &mut out).information, 8);
    assert_eq!(&out[..8], &[65, 0, 92, 0, 66, 0, 0, 0]);
    let mut state = VolumeState::default();
    assert!(!state.stop(false));
    assert_eq!(state.transact(), Err(CANCELLED));
    assert!(state.stop(true));
}
#[test]
fn mount_manager_actions_and_wire() {
    assert_eq!(
        mount_action(true, None, &[b'x', 0, b':', 0], true),
        Ok(MountAction::CreateDrive)
    );
    assert_eq!(
        mount_action(true, None, &[b'x', 0, b':', 0], false),
        Err(ACCESS_DENIED)
    );
    assert_eq!(
        mount_action(true, Some(&[b'x', 0, b':', 0]), &[], false),
        Ok(MountAction::DeleteDrive)
    );
    let mut out = [0; 64];
    let n = mountmgr_pair(&[b'v', 0], &[b'x', 0, b':', 0], true, &mut out).unwrap();
    assert_eq!(n, 38);
    assert_eq!(&out[..8], &[8, 0, 28, 0, 36, 0, 2, 0]);
    assert_eq!(&out[32..36], &[b'X', 0, b':', 0]);
    mountmgr_delete_id(&[9; 16], &mut out).unwrap();
    assert_eq!(&out[8..14], &[24, 0, 0, 0, 16, 0]);
    assert_eq!(&out[24..40], &[9; 16]);
}
#[test]
fn notify_records_and_reparse_deletion() {
    let mut record = [0u8; 18];
    record[..2].copy_from_slice(&14u16.to_le_bytes());
    record[4..8].copy_from_slice(&7u32.to_le_bytes());
    record[8..12].copy_from_slice(&2u32.to_le_bytes());
    record[12..14].copy_from_slice(&[65, 0]);
    let mut iter = Notifications::new(&record);
    assert_eq!(iter.next_record().unwrap().name, &[65, 0]);
    assert!(iter.next_record().is_none());
    assert!(iter.unlock);
    let mut reparse = [0u8; 8];
    reparse[..4].copy_from_slice(&0xa000000cu32.to_le_bytes());
    assert_eq!(validate_delete_reparse(&reparse, 0, 2), Ok(()));
    assert_eq!(validate_delete_reparse(&reparse, 0, 0), Err(ACCESS_DENIED));
}
#[test]
fn drive_delete_request_uses_mountmgr_symbolic_link() {
    let mut out = [0; 52];
    assert_eq!(mountmgr_delete_drive(&[b'z', 0, b':', 0], &mut out), Ok(52));
    assert_eq!(&out[..6], &[24, 0, 0, 0, 28, 0]);
    assert_eq!(&out[48..], &[b'Z', 0, b':', 0]);
}
#[test]
fn virtual_disk_dispatches_storage_and_mountdev_requests() {
    let mut b = [0u8; 32];
    b[..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        virtual_device_control(IOCTL_STORAGE_QUERY_PROPERTY, 12, 28, &mut b, 512, &[], None)
            .information,
        28
    );
    assert_eq!(&b[16..24], &[0, 2, 0, 0, 0, 2, 0, 0]);
    assert_eq!(
        virtual_device_control(
            IOCTL_MOUNTDEV_QUERY_UNIQUE_ID,
            0,
            18,
            &mut b,
            512,
            &[],
            Some(&[7; 16])
        )
        .information,
        18
    );
    assert_eq!(
        virtual_device_control(
            IOCTL_MOUNTDEV_QUERY_UNIQUE_ID,
            0,
            18,
            &mut b,
            512,
            &[],
            None
        )
        .status,
        UNRECOGNIZED_VOLUME
    );
}
#[test]
fn virtual_storage_handles_small_buffers_and_query_types() {
    let mut b = [0; 32];
    b[..4].copy_from_slice(&6u32.to_le_bytes());
    assert_eq!(
        virtual_device_control(IOCTL_STORAGE_QUERY_PROPERTY, 12, 7, &mut b, 512, &[], None).status,
        BUFFER_TOO_SMALL
    );
    b[..4].copy_from_slice(&6u32.to_le_bytes());
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        virtual_device_control(IOCTL_STORAGE_QUERY_PROPERTY, 12, 0, &mut b, 512, &[], None),
        Completion {
            status: SUCCESS,
            information: 0
        }
    );
    b[..4].copy_from_slice(&6u32.to_le_bytes());
    b[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        virtual_device_control(IOCTL_STORAGE_QUERY_PROPERTY, 12, 8, &mut b, 512, &[], None).status,
        NOT_SUPPORTED
    );
}
#[test]
fn prefixes_observe_component_boundaries_and_class_queries() {
    let name: Vec<u16> = "\\server\\share".encode_utf16().collect();
    let other: Vec<u16> = "\\server\\shared\\file".encode_utf16().collect();
    let entries = [Prefix {
        name: &name,
        volume: 1,
    }];
    assert_eq!(find_volume(&entries, &other, |a, b| a == b), None);
    assert_eq!(query_path(&entries, &other, true, |a, b| a == b), Ok(14));
    assert_eq!(
        query_path(&entries, &other, false, |a, b| a == b),
        Err(INVALID_DEVICE_REQUEST)
    );
}
