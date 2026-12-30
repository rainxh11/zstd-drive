//! Replay the standalone MSVC reference without linking it into Cargo tests.
use std::{
    mem::{MaybeUninit, offset_of},
    ptr::NonNull,
};
use winfsp_driver::{irp::*, name::*, statistics::*, sxs::Instance, transfer::*, wire::*};

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|n| n.to_le_bytes()).collect()
}
#[repr(align(16))]
struct Aligned(u8);

#[test]
fn patched_x64_reference() {
    assert_eq!(align_of::<Irp>(), 16);
    assert_eq!(align_of::<Request>(), 8);
    assert_eq!(align_of::<Statistics>(), 64);
    let mut records = include_str!("../reference/expected.txt").lines();
    let mut check = |actual: &[u8]| {
        let hex: String = actual.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(Some(hex.as_str()), records.next());
    };
    check(&words(&[
        size_of::<Irp>() as u32,
        offset_of!(Irp, context) as u32,
        size_of::<Request>() as u32,
        RESPONSE as u32,
        PAYLOAD as u32,
        WRITE_SIZE as u32,
        BASE as u32,
        size_of::<Statistics>() as u32,
        SPECIFIC as u32,
        FAST_IO as u32,
        MAX_MARKER as u32,
        READ as u32,
        WRITE as u32,
        PAGING_IO,
        NO_CACHE,
        MDL_COMPLETE as u32,
        CACHE_SUPPORTED,
    ]));
    let mut mem = Aligned(0);
    let request: NonNull<()> = NonNull::from(&mut mem.0).cast();
    for f in 0..16 {
        for major in [READ, WRITE] {
            let mut slot = MaybeUninit::new(request.as_ptr().map_addr(|a| a | f));
            let ctx = Context::dispatch(major, &mut slot, Parent::Unrelated).unwrap();
            assert_eq!(ctx.request(), None);
            let [first, second] = [ctx.held().bits(), ctx.inherited().bits()];
            let top = Locks::from_bits((f >> 2) as u8).unwrap();
            let mut ctx = Context::dispatch(
                major,
                &mut slot,
                Parent::SameNode {
                    held: top,
                    inherited: Locks::NONE,
                },
            )
            .unwrap();
            ctx.install(request).unwrap();
            ctx.set_held(Locks::from_bits((f & 3) as u8).unwrap());
            assert_eq!(ctx.request(), Some(request));
            let row = [first, second, ctx.held().bits(), ctx.inherited().bits()];
            if major == READ {
                check(&row)
            } else {
                assert_eq!(row, [0, 0, (f & 3) as u8, (f >> 2) as u8]);
            }
        }
    }
    for op in [Operation::Read, Operation::Write] {
        let t = Transfer {
            op,
            offset: 1 << 32,
            length: 65535,
            key: 41,
            flags: PAGING_IO,
        };
        let r = t
            .encode(
                0x123456789abcdef0u64.try_into().unwrap(),
                23,
                37,
                0x76543210u64.try_into().unwrap(),
            )
            .unwrap();
        check(&r.0);
    }
    let instance = Instance::from_driver_name(&utf16(r"\Driver\WinFsp+20261230T192145Z"));
    for text in [instance.ident(), instance.suffix()] {
        check(
            &text
                .iter()
                .flat_map(|ch| ch.to_le_bytes())
                .collect::<Vec<_>>(),
        );
    }
    let mut table = [5; 128];
    table[b'*' as usize] = 8;
    table[b'!' as usize] = 16;
    let names = Names(&table);
    for s in [
        "\\",
        r"bad\\dir",
        r"\a\b::$DaTa",
        "x:s!",
        "x:",
        "*.vhdx",
        "a:b:c",
        "ab\\",
        r"z:ab\cd",
        "\u{1234}",
    ] {
        let p = utf16(s);
        let valid = names.path(&p, 12, true);
        let (a, b) = suffix(&p);
        let (len, ty) = match valid {
            Some(Name::Stream {
                name,
                explicit_data,
            }) => (size_of_val(name) as u8, explicit_data as u8),
            _ => (0, 0),
        };
        check(&[
            valid.is_some() as u8,
            names.pattern(&p, 12) as u8,
            size_of_val(a) as u8,
            size_of_val(b) as u8,
            len,
            ty,
        ]);
    }
    let slots = [Statistics::default(), Statistics::default()];
    for n in [0, 55, 56, 57, 127, 128, 255, 256, 300] {
        let mut output = vec![0xff; n];
        let (status, written) = Statistics::copy(&slots, Some(&mut output));
        check(&words(&[status.0, written as u32]));
        if written != 0 {
            check(&output[..written]);
        }
        assert!(output[written..].iter().all(|b| *b == 0xff));
    }
    for scenario in 0..8 {
        let inherited: [u8; 16] = std::array::from_fn(|bits| {
            let address = NonNull::<()>::dangling();
            let value = match scenario {
                1 => FAST_IO,
                2 => 2,
                _ => 0x10000,
            };
            let node = Node {
                address,
                kind: if scenario == 5 { 0 } else { 0x425a },
            };
            let parent = Parent::classify(
                value,
                0x10000,
                Some(node),
                || {
                    assert!(!matches!(scenario, 1 | 2));
                    Header {
                        kind: if scenario == 3 { 0 } else { 6 },
                        current: if scenario == 4 { 2 } else { 1 },
                        count: 1,
                    }
                },
                || {
                    assert!(!matches!(scenario, 3..=5));
                    (scenario < 6).then_some(address)
                },
                || {
                    assert_eq!(scenario, 0);
                    (
                        Locks::from_bits((bits & 3) as u8).unwrap(),
                        Locks::from_bits((bits >> 2) as u8).unwrap(),
                    )
                },
            );
            let mut slot = MaybeUninit::uninit();
            Context::dispatch(WRITE, &mut slot, parent)
                .unwrap()
                .inherited()
                .bits()
        });
        check(&inherited);
    }
    use winfsp_driver::ops::{self, Create, RequestBuilder, SetInformation};
    for kind in [1, 2, 3, 4, 7, 8, 9, 10, 11, 12, 13, 14, 19, 20, 21] {
        let mut storage = [0xab; 256];
        let mut r = RequestBuilder::new(
            &mut storage,
            kind,
            0x123456789abcdef0u64.try_into().unwrap(),
        )
        .unwrap();
        if !matches!(kind, ops::CREATE | ops::QUERY_VOLUME | ops::SET_VOLUME) {
            r.contexts(0x1122334455667788, 0x9988776655443322);
        }
        let x = b"x\0\0\0";
        match kind {
            ops::CREATE => r.create(Create {
                name: b"a\0:\0b\0\0\0",
                options: 0x3020100,
                attributes: 22,
                allocation_size: 0x100000010,
                access_token: 0x100000020,
                desired_access: 33,
                granted_access: 44,
                share_access: 5,
                flags: 257,
                named_stream: 2,
                security_descriptor: b"abcd",
                extra: b"xyz",
            }),
            ops::OVERWRITE => r.overwrite(13, 0x800000000, true, b"xyz"),
            ops::CLEANUP => r.cleanup(33, x),
            ops::SET_INFORMATION => r.set_information(SetInformation::Rename {
                name: x,
                token: 0x200000001,
                flags: Some(3),
            }),
            ops::SET_EA => r.set_ea(b"xyz"),
            ops::SET_VOLUME => r.set_volume_label(x),
            ops::QUERY_DIRECTORY => r.query_directory(
                0x100000020u64.try_into().unwrap(),
                65536,
                Some(x),
                Some(b"y\0\0\0"),
                3,
            ),
            ops::SET_SECURITY => r.set_security(5, b"abcd"),
            _ => Ok(&mut r),
        }
        .unwrap();
        check(r.finish());
    }
    assert_eq!(records.next(), None);
}
