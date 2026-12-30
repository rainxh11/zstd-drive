#[cfg(test)]
fn fixture(hex: &str) -> Vec<u8> {
    hex.lines()
        .flat_map(|line| {
            (0..line.len())
                .step_by(2)
                .map(move |i| u8::from_str_radix(&line[i..i + 2], 16).unwrap())
        })
        .collect()
}

#[test]
fn legacy_is_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("legacy.zdrive");
    let bytes = fixture(include_str!("../../../fixtures/v1.hex"));
    std::fs::write(&path, &bytes).unwrap();
    assert!(matches!(
        zd_core::Store::open(&path, None),
        Err(zd_core::StoreError::Version)
    ));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn golden() {
    use zd_core::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.zdrive");
    std::fs::write(&path, fixture(include_str!("../../../fixtures/v2.hex"))).unwrap();
    let s = Store::open(&path, None).unwrap();
    assert_eq!(s.check(true).unwrap().logical, 68608);
    let mut bytes = [0; 4097];
    let id = lookup(&s.db, "sample").unwrap();
    assert_eq!(read(&s.db, &s.volume, id, 64511, &mut bytes).unwrap(), 4097);
    assert_eq!(bytes[0], 0);
    assert_eq!(bytes[1..], [25; 4096]);
}

#[cfg(windows)]
#[test]
fn case_rule_matches_host_ordinals() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CompareStringOrdinal(
            a: *const u16,
            na: i32,
            b: *const u16,
            nb: i32,
            ignore_case: i32,
        ) -> i32;
    }
    let samples = [
        "A", "a", "I", "ı", "i", "İ", "Σ", "ς", "σ", "é", "e\u{301}", "É", "ق", "ع", "𐐀", "𐐨",
        "🙂", "𠀀", "ß", "SS",
    ];
    for a in samples {
        for b in samples {
            let left = zd_platform::wide(a);
            let right = zd_platform::wide(b);
            // SAFETY: both buffers are terminated and live until the ordinal comparison returns.
            let cmp = unsafe { CompareStringOrdinal(left.as_ptr(), -1, right.as_ptr(), -1, 1) };
            assert_ne!(cmp, 0);
            assert_eq!(
                zd_core::names::key(a).cmp(&zd_core::names::key(b)),
                cmp.cmp(&2),
                "{a:?} {b:?}"
            );
        }
    }
}
