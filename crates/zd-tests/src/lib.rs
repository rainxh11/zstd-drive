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

#[cfg(windows)]
#[test]
fn windows_metadata_is_atomic_and_survives_replay_and_compaction() -> anyhow::Result<()> {
    use zd_core::*;
    let d = tempfile::tempdir()?;
    let path = d.path().join("windows.zdrive");
    let owner = zd_platform::owner()?;
    let root = zd_platform::windows_root_descriptor()?;
    let descriptor = zd_platform::descriptor(false)?;
    let meta = |target: Option<&str>| WindowsMetadata {
        security: descriptor.clone(),
        symlink: target.map(str::to_owned),
    };
    let v = Store::format_with_security(&path, &owner, 1 << 30, 65536, 1, Some(root.clone()))?;
    let mut engine = Engine::mount(&path, &owner)?;
    assert!(engine.create("no-acl", false, 0).is_err());
    let file = engine.create_with_metadata("sample", false, 0, Some(meta(None)))?;
    engine.write(file, Some(0), b"data", false)?;
    assert!(engine.update_windows(file, meta(Some("hidden"))).is_err());
    for invalid in [
        "",
        r"..\outside",
        r"\root",
        r"X:\foreign",
        r"\\server\share",
        "file:stream",
        "aux",
    ] {
        assert!(
            engine
                .create_with_metadata("bad", false, 0, Some(meta(Some(invalid))))
                .is_err()
        );
        assert!(lookup(engine.db(), "bad").is_err());
    }
    let mut malformed = meta(None);
    malformed.security[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(engine.update_windows(file, malformed).is_err());
    assert_eq!(engine.db().windows(file), Some(&meta(None)));
    let link = engine.create_with_metadata("link", false, 0, Some(meta(Some("sample"))))?;
    let dir_link = engine.create_with_metadata("redirect", true, 0, Some(meta(Some("sub"))))?;
    assert!(
        engine
            .create_with_metadata(r"redirect\child", false, 0, Some(meta(None)))
            .is_err()
    );
    assert!(engine.write(link, Some(0), b"bad", false).is_err());
    engine.rename(link, "renamed", false)?;
    engine.flush()?;
    drop(engine); // Unclean reopen replays metadata records.
    let mut engine = Engine::mount(&path, &owner)?;
    assert_eq!(lookup(engine.db(), "renamed")?, link);
    assert_eq!(engine.db().windows(link), Some(&meta(Some("sample"))));
    engine.unlink(dir_link)?;
    assert!(engine.db().windows(dir_link).is_none());
    engine.shutdown()?;
    Store::shrink(&path, &owner, v.uuid, |_| {})?;
    let store = Store::open(&path, None)?;
    assert_eq!(store.db.windows(ROOT).unwrap().security, root);
    assert_eq!(store.db.windows(link), Some(&meta(Some("sample"))));
    assert_eq!(store.check(true)?.logical, 4);
    Ok(())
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
#[ignore = "requires ZD_LINK_TEST_DRIVE and ZD_LINK_TEST_HOST on a local WinFsp host"]
fn mounted_relative_links() -> anyhow::Result<()> {
    use std::{
        fs,
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    use zd_core::*;
    use zd_platform as os;
    let drive = os::free_drive(&std::env::var("ZD_LINK_TEST_DRIVE")?)?;
    anyhow::ensure!(!matches!(drive.as_str(), "Z:" | "T:"));
    let host = os::plain_path(std::path::Path::new(&std::env::var("ZD_LINK_TEST_HOST")?))?;
    let temp = tempfile::tempdir()?;
    let path = os::backing(&temp.path().join("private").join("links.zdrive"), true)?;
    let owner = os::owner()?;
    let root = os::windows_root_descriptor()?;
    let volume = Store::format_with_security(&path, &owner, 1 << 25, 65536, 1, Some(root.clone()))?;
    let mut e = Engine::mount(&path, &owner)?;
    let meta = |target: Option<&str>| {
        Some(WindowsMetadata {
            security: root.clone(),
            symlink: target.map(str::to_owned),
        })
    };
    e.create_with_metadata("folder", true, 0, meta(None))?;
    let id = e.create_with_metadata(r"folder\sample", false, 0, meta(None))?;
    e.write(id, Some(0), b"local data", false)?;
    e.create_with_metadata("alias", true, 0, meta(Some("folder")))?;
    e.create_with_metadata("file-link", false, 0, meta(Some(r"folder\sample")))?;
    e.shutdown()?;
    let uuid = volume.uuid.to_string();
    let mut child = Command::new(host)
        .arg("mount")
        .arg(&path)
        .arg(&drive)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut ready = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut ready)?;
    anyhow::ensure!(
        ready.trim() == format!("mounted {drive} {uuid} pid={}", child.id()),
        "mount failed"
    );
    let result = (|| -> anyhow::Result<()> {
        let stats: serde_json::Value = serde_json::from_str(&os::request(&drive, "stats")?)?;
        anyhow::ensure!(stats["uuid"] == uuid && stats["pid"] == child.id());
        for name in [r"alias\sample", "file-link"] {
            anyhow::ensure!(fs::read(format!(r"{drive}\{name}"))? == b"local data");
        }
        anyhow::ensure!(
            fs::read_link(format!(r"{drive}\file-link"))? == std::path::Path::new(r"folder\sample")
        );
        Ok(())
    })();
    os::unmount(&drive, &uuid)?;
    anyhow::ensure!(child.wait()?.success());
    result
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
