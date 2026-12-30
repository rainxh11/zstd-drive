use core::num::NonZeroU64;
use winfsp_driver::{ops::*, status::*};
fn hint() -> NonZeroU64 {
    NonZeroU64::new(123).unwrap()
}
fn n16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn n32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
#[test]
fn create_has_aligned_extra_buffers_and_terminators() {
    let mut b = [0u8; 256];
    let mut r = RequestBuilder::new(&mut b, CREATE, hint()).unwrap();
    r.create(Create {
        name: b"\\\0a\0\0\0",
        options: 0x01000000,
        attributes: 0x20,
        allocation_size: 8,
        access_token: 9,
        desired_access: 1,
        granted_access: 2,
        share_access: 3,
        flags: 0x180,
        named_stream: 6,
        security_descriptor: &[7, 8, 9],
        extra: &[4, 5],
    })
    .unwrap();
    let b = r.finish();
    assert_eq!(n16(b, 2) as usize, b.len());
    assert_eq!((n16(b, 80), n16(b, 82)), (0, 6));
    assert_eq!((n16(b, 24), n16(b, 26)), (8, 3));
    assert_eq!((n16(b, 60), n16(b, 62)), (16, 2));
    assert_eq!(&b[96..99], &[7, 8, 9]);
    assert_eq!(&b[104..106], &[4, 5]);
    assert_eq!(n32(b, 64), 0x180);
    assert_eq!(n16(b, 72), 6);
}
#[test]
fn directory_and_set_operations_validate_and_encode() {
    let mut b = [0; 256];
    let mut r = RequestBuilder::new(&mut b, QUERY_DIRECTORY, hint()).unwrap();
    assert_eq!(r.set_ea(&[1]).err(), Some(INVALID_PARAMETER));
    r.contexts(5, 6)
        .query_directory(hint(), 128, Some(b"*\0\0\0"), Some(b"a\0\0\0"), 3)
        .unwrap();
    let b = r.finish();
    assert_eq!(
        (n16(b, 44), n16(b, 46), n16(b, 48), n16(b, 50)),
        (0, 4, 4, 4)
    );
    assert_eq!(n32(b, 52), 3);
    let mut b = [0; 128];
    let mut r = RequestBuilder::new(&mut b, SET_INFORMATION, hint()).unwrap();
    r.file_name(b"a\0\0\0")
        .unwrap()
        .set_information(SetInformation::Rename {
            name: b"b\0\0\0",
            token: 4,
            flags: Some(1),
        })
        .unwrap();
    let b = r.finish();
    assert_eq!(n32(b, 32), 65);
    assert_eq!((n16(b, 40), n16(b, 42)), (4, 4));
    assert_eq!(n32(b, 56), 1);
}
#[test]
fn bounded_response_and_identity() {
    let mut b = [0; 144];
    b[2..4].copy_from_slice(&144u16.to_le_bytes());
    b[4..8].copy_from_slice(&QUERY_SECURITY.to_le_bytes());
    b[8..16].copy_from_slice(&123u64.to_le_bytes());
    b[24..26].copy_from_slice(&4u16.to_le_bytes());
    b[26..28].copy_from_slice(&3u16.to_le_bytes());
    b[132..135].copy_from_slice(&[1, 2, 3]);
    let r = Response::parse(&b, QUERY_SECURITY, hint()).unwrap();
    assert_eq!(r.payload(24).unwrap(), &[1, 2, 3]);
    assert!(r.check_transfer(0).is_ok());
    assert!(Response::parse(&b, QUERY_EA, hint()).is_err());
    b[26..28].copy_from_slice(&13u16.to_le_bytes());
    assert!(
        Response::parse(&b, QUERY_SECURITY, hint())
            .unwrap()
            .payload(24)
            .is_err()
    );
}
#[test]
fn directory_and_stream_records_are_checked() {
    let mut records = [0u8; 112];
    records[..2].copy_from_slice(&106u16.to_le_bytes());
    records[104..106].copy_from_slice(b"x\0");
    let mut it = Records::directories(&records);
    assert_eq!(&it.next_record().unwrap().unwrap()[104..], b"x\0");
    assert!(it.next_record().unwrap().is_none());
    records[..2].copy_from_slice(&107u16.to_le_bytes());
    assert!(Records::directories(&records).next_record().is_err());
    records[..2].copy_from_slice(&25u16.to_le_bytes());
    assert!(Records::streams(&records).next_record().is_err());
}
#[test]
fn converts_directory_and_stream_information() {
    let mut dir = [0; 112];
    dir[..2].copy_from_slice(&106u16.to_le_bytes());
    dir[8..12].copy_from_slice(&0x20u32.to_le_bytes());
    dir[24..32].copy_from_slice(&42u64.to_le_bytes());
    dir[104..106].copy_from_slice(b"a\0");
    let mut out = [0; 160];
    let r = copy_directory(&dir, &mut out, 1, false, false).unwrap();
    assert_eq!((r.status, r.written), (SUCCESS, 66));
    assert_eq!(n32(&out, 56), 0x20);
    assert_eq!(n32(&out, 60), 2);
    assert_eq!(&out[40..48], &42u64.to_le_bytes());
    assert_eq!(&out[64..66], b"a\0");
    let mut out = [0; 65];
    let r = copy_directory(&dir, &mut out, 1, false, false).unwrap();
    assert_eq!((r.status, r.written), (BUFFER_OVERFLOW, 65));
    let mut stream = [0; 32];
    stream[..2].copy_from_slice(&26u16.to_le_bytes());
    stream[8..16].copy_from_slice(&17u64.to_le_bytes());
    stream[24..26].copy_from_slice(b"s\0");
    let mut out = [0; 64];
    let r = copy_streams(&stream, &mut out).unwrap();
    assert_eq!((r.status, r.written), (SUCCESS, 40));
    assert_eq!(n32(&out, 4), 16);
    assert_eq!(&out[24..40], b":\0s\0:\0$\0D\0A\0T\0A\0");
}
#[test]
fn fixed_file_information_uses_node_and_handle_state() {
    let info = FileInfo {
        attributes: 0,
        reparse_tag: 77,
        allocation_size: 4096,
        file_size: 23,
        creation_time: 1,
        last_access_time: 2,
        last_write_time: 3,
        change_time: 4,
        index_number: 999,
        hard_links: 0,
        ea_size: 8,
    };
    let state = FileState {
        index_number: 42,
        delete_pending: true,
        directory: true,
        position: 13,
        extended_attributes: true,
    };
    let mut out = [0; 64];
    assert_eq!(
        copy_file_information(5, &info, state, &mut out).unwrap(),
        24
    );
    assert_eq!(&out[8..16], &23u64.to_le_bytes());
    assert_eq!(n32(&out, 16), 1);
    assert_eq!(&out[20..22], &[1, 1]);
    copy_file_information(6, &info, state, &mut out).unwrap();
    assert_eq!(&out[..8], &42u64.to_le_bytes());
    copy_file_information(7, &info, state, &mut out).unwrap();
    assert_eq!(n32(&out, 0), 12);
    copy_file_information(4, &info, state, &mut out).unwrap();
    assert_eq!(n32(&out, 32), 0x80);
    assert_eq!(
        copy_file_information(5, &info, state, &mut out[..23]),
        Err(BUFFER_TOO_SMALL)
    );
}
#[test]
fn volume_units_and_label_bounds() {
    let info = VolumeInfo {
        total_size: 10000,
        free_size: 5000,
        label: b"x\0",
    };
    let geo = VolumeGeometry {
        sector_size: 512,
        sectors_per_allocation_unit: 2,
        creation_time: 4,
        serial_number: 5,
    };
    let mut out = [0; 32];
    assert_eq!(
        copy_volume_information(7, &info, geo, &mut out)
            .unwrap()
            .written,
        32
    );
    assert_eq!(&out[..8], &9u64.to_le_bytes());
    assert_eq!(&out[16..24], &4u64.to_le_bytes());
    let r = copy_volume_information(1, &info, geo, &mut out).unwrap();
    assert_eq!(r.written, 20);
    assert_eq!(&out[18..20], b"x\0");
    assert_eq!(
        copy_volume_information(
            3,
            &info,
            VolumeGeometry {
                sector_size: 0,
                ..geo
            },
            &mut out
        ),
        Err(INVALID_PARAMETER)
    );
}
#[test]
fn ea_chain_rejects_bad_offsets_and_terminators() {
    let mut ea = [0u8; 12];
    ea[5] = 1;
    ea[6..8].copy_from_slice(&2u16.to_le_bytes());
    ea[8] = b'a';
    ea[10..12].copy_from_slice(&[1, 2]);
    let mut it = EaEntries::new(&ea);
    let e = it.next_entry().unwrap().unwrap();
    assert_eq!(e.name, b"a");
    assert_eq!(e.value, &[1, 2]);
    assert!(it.next_entry().unwrap().is_none());
    ea[0] = 4;
    assert!(EaEntries::new(&ea).next_entry().is_err());
    ea[0] = 0;
    ea[9] = 1;
    assert!(EaEntries::new(&ea).next_entry().is_err());
}
#[test]
fn self_relative_security_descriptor_bounds() {
    let mut sd = [0u8; 48];
    sd[0] = 1;
    sd[2..4].copy_from_slice(&0x8004u16.to_le_bytes());
    sd[16..20].copy_from_slice(&20u32.to_le_bytes());
    sd[20] = 2;
    sd[22..24].copy_from_slice(&12u16.to_le_bytes());
    sd[24..26].copy_from_slice(&1u16.to_le_bytes());
    sd[30..32].copy_from_slice(&4u16.to_le_bytes());
    assert_eq!(validate_security_descriptor(&sd), Ok(()));
    sd[30..32].copy_from_slice(&8u16.to_le_bytes());
    assert_eq!(validate_security_descriptor(&sd), Err(INVALID_PARAMETER));
    sd[16..20].copy_from_slice(&100u32.to_le_bytes());
    assert_eq!(validate_security_descriptor(&sd), Err(INVALID_PARAMETER));
}
#[test]
fn create_response_checks_type_and_variable_fields() {
    let mut b = [0u8; 132];
    b[2..4].copy_from_slice(&132u16.to_le_bytes());
    b[4..8].copy_from_slice(&CREATE.to_le_bytes());
    b[8..16].copy_from_slice(&123u64.to_le_bytes());
    b[16..20].copy_from_slice(&1u32.to_le_bytes());
    b[120..122].copy_from_slice(&0u16.to_le_bytes());
    b[122..124].copy_from_slice(&2u16.to_le_bytes());
    b[128..130].copy_from_slice(b"a\0");
    let r = Response::parse(&b, CREATE, hint()).unwrap();
    assert_eq!(r.opened().unwrap().name, b"a\0");
    b[122..124].copy_from_slice(&9u16.to_le_bytes());
    assert!(
        Response::parse(&b, CREATE, hint())
            .unwrap()
            .opened()
            .is_err()
    );
}
#[test]
fn metadata_completion_rounds_and_rejects_stale_query() {
    use winfsp_driver::nodes::{Node, Open};
    let mut node = Node::new(1);
    let _handle = node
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
    let mut b = [0u8; 128];
    b[2..4].copy_from_slice(&128u16.to_le_bytes());
    b[4..8].copy_from_slice(&OVERWRITE.to_le_bytes());
    b[8..16].copy_from_slice(&123u64.to_le_bytes());
    b[32..40].copy_from_slice(&100u64.to_le_bytes());
    b[40..48].copy_from_slice(&4100u64.to_le_bytes());
    let r = Response::parse(&b, OVERWRITE, hint()).unwrap();
    let effect = apply_file_completion(
        &r,
        &mut node,
        FileCompletion::Overwrite,
        4096,
        100,
        true,
        true,
    )
    .unwrap();
    assert!(effect.updated && effect.clear_streams && effect.invalidate_ea);
    assert_eq!(node.info.allocation_size, 8192);
    assert!(node.truncate_on_close);
    b[4..8].copy_from_slice(&QUERY_INFORMATION.to_le_bytes());
    let r = Response::parse(&b, QUERY_INFORMATION, hint()).unwrap();
    let effect = apply_file_completion(
        &r,
        &mut node,
        FileCompletion::Query { version: 0 },
        4096,
        100,
        true,
        true,
    )
    .unwrap();
    assert!(!effect.updated);
    assert_eq!(node.info_change, 1);
}
#[test]
fn late_create_does_not_replace_existing_node_metadata() {
    use winfsp_driver::nodes::{Node, Open};
    let mut node = Node::new(7);
    let _a = node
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
    let _b = node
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
    node.info.file_size = 123;
    let mut b = [0u8; 128];
    b[2..4].copy_from_slice(&128u16.to_le_bytes());
    b[4..8].copy_from_slice(&CREATE.to_le_bytes());
    b[8..16].copy_from_slice(&123u64.to_le_bytes());
    b[16..20].copy_from_slice(&2u32.to_le_bytes());
    b[64..72].copy_from_slice(&20u64.to_le_bytes());
    let r = Response::parse(&b, CREATE, hint()).unwrap();
    let effect =
        apply_file_completion(&r, &mut node, FileCompletion::Open, 4096, 1, true, true).unwrap();
    assert!(!effect.updated);
    assert_eq!(node.info.file_size, 123);
    assert!(node.truncate_on_close);
}
#[test]
fn ea_index_copy_handles_alignment_and_short_buffers() {
    let mut src = [0; 24];
    src[0..4].copy_from_slice(&12u32.to_le_bytes());
    src[5] = 1;
    src[8] = b'a';
    src[17] = 1;
    src[20] = b'b';
    let mut out = [0; 24];
    let (result, next) =
        copy_ea_index(&src, &mut out, 1, true, false, |c| c.to_ascii_uppercase()).unwrap();
    assert_eq!((result.status, result.written, next), (SUCCESS, 22, 3));
    assert_eq!(n32(&out, 0), 12);
    assert_eq!(out[8], b'A');
    assert_eq!(out[20], b'B');
    let mut out = [0; 10];
    let (result, next) = copy_ea_index(&src, &mut out, 1, true, false, |c| c).unwrap();
    assert_eq!(
        (result.status, result.written, next),
        (BUFFER_OVERFLOW, 10, 2)
    );
    assert_eq!(
        copy_ea_index(&src, &mut out[..9], 1, true, false, |c| c),
        Err(BUFFER_TOO_SMALL)
    );
}
#[test]
fn create_metadata_then_cleanup_and_close_flow() {
    use winfsp_driver::nodes::{HandleState, Node, Open};
    let mut req = [0u8; 128];
    let mut builder = RequestBuilder::new(&mut req, CREATE, hint()).unwrap();
    builder
        .create(Create {
            name: b"x\0\0\0",
            options: 0x02000000,
            attributes: 0,
            allocation_size: 0,
            access_token: 0,
            desired_access: 1,
            granted_access: 1,
            share_access: 7,
            flags: 0,
            named_stream: 0,
            security_descriptor: &[],
            extra: &[],
        })
        .unwrap();
    assert_eq!(n32(builder.finish(), 4), CREATE);
    let mut raw = [0u8; 128];
    raw[2..4].copy_from_slice(&128u16.to_le_bytes());
    raw[4..8].copy_from_slice(&CREATE.to_le_bytes());
    raw[8..16].copy_from_slice(&123u64.to_le_bytes());
    raw[16..20].copy_from_slice(&2u32.to_le_bytes());
    raw[40..44].copy_from_slice(&1u32.to_le_bytes());
    raw[64..72].copy_from_slice(&10u64.to_le_bytes());
    let response = Response::parse(&raw, CREATE, hint()).unwrap();
    let opened = response.opened().unwrap();
    assert_eq!(opened.granted_access, 1);
    let mut node = Node::new(3);
    let mut handle = node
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
    apply_file_completion(
        &response,
        &mut node,
        FileCompletion::Open,
        4096,
        55,
        true,
        true,
    )
    .unwrap();
    assert_eq!(node.info.allocation_size, 4096);
    let cleanup = node.prepare_cleanup(&handle, false, false).unwrap();
    assert!(cleanup.last_handle);
    assert_eq!(cleanup.truncate, Some(10));
    node.cleanup(&mut handle, false, 4096).unwrap();
    assert_eq!(handle.state(), HandleState::Cleaned);
    node.close(&mut handle, 4096).unwrap();
    assert_eq!(handle.state(), HandleState::Closed);
}
#[test]
fn create_descriptor_is_only_applied_to_first_open() {
    use winfsp_driver::nodes::{Node, Open};
    let mut raw = [0u8; 148];
    raw[2..4].copy_from_slice(&148u16.to_le_bytes());
    raw[4..8].copy_from_slice(&CREATE.to_le_bytes());
    raw[8..16].copy_from_slice(&123u64.to_le_bytes());
    raw[44..48].copy_from_slice(&[0, 0, 20, 0]);
    raw[124..128].copy_from_slice(&2u32.to_le_bytes());
    raw[128] = 1;
    raw[130..132].copy_from_slice(&0x8000u16.to_le_bytes());
    let response = Response::parse(&raw, CREATE, hint()).unwrap();
    let opened = response.opened().unwrap();
    let mut node = Node::new(1);
    let _a = node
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
    let mut storage = [0; 20];
    assert_eq!(
        copy_open_security(&opened, true, &node, &mut storage),
        Ok(Some(20))
    );
    assert_eq!(storage[0], 1);
    let _b = node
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
    assert_eq!(
        copy_open_security(&opened, true, &node, &mut storage),
        Ok(None)
    );
}
#[test]
fn overwrite_marks_only_open_stream_nodes() {
    use winfsp_driver::nodes::{Node, Open};
    let mut open = Node::new(1);
    let _h = open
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
    let mut closed = Node::new(2);
    assert_eq!(mark_overwritten_streams(&mut [&mut open, &mut closed]), 1);
    assert!(open.delete_pending);
    assert!(!closed.delete_pending);
}
#[test]
fn set_security_response_invalidates_bad_cache_data() {
    let mut raw = [0u8; 148];
    raw[2..4].copy_from_slice(&148u16.to_le_bytes());
    raw[4..8].copy_from_slice(&SET_SECURITY.to_le_bytes());
    raw[8..16].copy_from_slice(&123u64.to_le_bytes());
    raw[24..26].copy_from_slice(&99u16.to_le_bytes());
    raw[26..28].copy_from_slice(&20u16.to_le_bytes());
    raw[128] = 1;
    raw[130..132].copy_from_slice(&0x8000u16.to_le_bytes());
    assert!(
        Response::parse(&raw, SET_SECURITY, hint())
            .unwrap()
            .set_security_descriptor()
            .unwrap()
            .is_some()
    );
    raw[128] = 0;
    assert!(
        Response::parse(&raw, SET_SECURITY, hint())
            .unwrap()
            .set_security_descriptor()
            .unwrap()
            .is_none()
    );
}
