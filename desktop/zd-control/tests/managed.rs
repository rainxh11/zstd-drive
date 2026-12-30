#![cfg(windows)]
use std::{
    fs,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zd_control::{offline::*, *};
use zd_platform as os;

fn wait(c: &Controller, pred: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let start = Instant::now();
    let mut last = None;
    while start.elapsed() < Duration::from_secs(25) {
        if let Some(v) = c.latest() {
            if pred(&v) {
                return v;
            }
            if let Some(error) = &v.error {
                panic!("{error}")
            }
            last = Some(v);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    panic!("timeout: {last:?}")
}

#[test]
#[ignore = "requires an explicitly reserved host letter and disposable root via managed.ps1"]
fn managed() {
    let bin = PathBuf::from(std::env::var_os("ZD_GUI_BIN").unwrap());
    let root =
        os::plain_path(&PathBuf::from(std::env::var_os("ZD_GUI_FIXTURES").unwrap())).unwrap();
    let drive = os::free_drive(&std::env::var("ZD_GUI_DRIVE").unwrap()).unwrap();
    assert!(!matches!(drive.as_str(), "Z:" | "T:"));
    let run = Uuid::new_v4().to_string();
    let dir = root.join("runs").join(&run);
    let evidence = root.join("evidence").join(&run);
    assert!(!dir.exists() && !evidence.exists());
    os::private_dir(&dir).unwrap();
    os::private_dir(&evidence).unwrap();
    println!("managed run {run} {drive}");
    let path = dir.join("été scratch.zdrive");
    let cli = bin.join("zdrive.exe");
    let start = || {
        Controller::with_paths(evidence.clone(), bin.join("zd-windows.exe"), cli.clone()).unwrap()
    };
    let c = start();
    let s = wait(&c, |_| true);
    let create_req = |path, windows_metadata| {
        Request::Create(Create {
            windows_metadata,
            path,
            quota: 2 << 30,
            chunk_kib: 64,
            level: 3,
        })
    };
    c.send(s.generation, create_req(path.clone(), true));
    let s = wait(&c, |s| s.selected.is_some());
    let first = s.selected.as_ref().unwrap().info.uuid;
    assert!(s.selected.as_ref().unwrap().info.windows_metadata);
    let mounted =
        |s: &Snapshot| s.session.as_ref().is_some_and(Session::verified) && s.operation.is_none();
    c.send(s.generation, Request::Mount(drive.clone()));
    let s = wait(&c, mounted);
    assert!(s.reason(Action::Remove).is_some());
    let target = VolumeRef {
        path: path.clone(),
        uuid: first,
    };
    assert!(delete_container(&cli, &target).is_err());
    assert!(path.is_file());
    let mut config = Configuration {
        compression_threads: 4,
        gpu_enabled: true,
        ..Default::default()
    };
    c.send(s.generation, Request::Decoder(config.clone()));
    let s = wait(&c, |s| {
        s.session
            .as_ref()
            .and_then(|s| s.stats.as_ref())
            .is_some_and(|v| v.gpu.requested == "auto" && v.compression_threads == 4)
    });
    config.thread_overrides.insert(first, 6);
    config.gpu_overrides.insert(first, false);
    c.send(s.generation, Request::Decoder(config));
    let s = wait(&c, |s| {
        s.session
            .as_ref()
            .and_then(|s| s.stats.as_ref())
            .is_some_and(|v| v.gpu.requested == "off" && v.compression_threads == 6)
    });
    let session = s.session.unwrap();
    assert!(session.stats.as_ref().unwrap().windows_metadata);
    assert!(!session.id.mount_manager);
    assert_eq!(session.id.uuid, first);
    let id = session.id.mount_id;
    let mapping = os::SessionDrive::capture(&drive).unwrap();
    let path_on_drive = PathBuf::from(format!("{drive}\\"));
    let original = path_on_drive.join("original.bin");
    let renamed = path_on_drive.join("renamed.bin");
    let data = (0..131073).map(|v| (v % 251) as u8).collect::<Vec<_>>();
    fs::write(evidence.join("expected.bin"), &data).unwrap();
    assert!(mapping.matches());
    let mut f = fs::File::create_new(&original).unwrap();
    f.write_all(&data).unwrap();
    f.sync_all().unwrap();
    drop(f);
    assert!(mapping.matches());
    fs::rename(&original, &renamed).unwrap();
    let held = fs::File::open(&renamed).unwrap();
    c.send(s.generation, Request::Stop(true));
    let busy = wait(&c, |s| {
        s.session.as_ref().is_some_and(|v| v.phase == Phase::Busy)
    });
    assert!(!busy.done);
    drop(held);
    drop(c);
    std::thread::sleep(Duration::from_millis(180));
    let c = start();
    let s = wait(&c, mounted);
    assert_eq!(s.session.as_ref().unwrap().id.mount_id, id);
    let second = dir.join("second.zdrive");
    c.send(s.generation, create_req(second.clone(), false));
    let s = wait(&c, |s| s.selected.is_some() && mounted(s));
    assert_eq!(s.session.as_ref().unwrap().id.uuid, first);
    c.send(s.generation, Request::Stop(false));
    let s = wait(&c, |s| s.session.is_none());
    assert_eq!(s.selected.unwrap().path, second);
    assert!(check(&cli, &second).unwrap().full);
    c.send(s.generation, Request::Inspect(path.clone()));
    let s = wait(&c, |s| {
        s.selected.as_ref().is_some_and(|v| v.info.uuid == first)
    });
    c.send(s.generation, Request::Mount(drive.clone()));
    let s = wait(&c, mounted);
    assert_ne!(s.session.as_ref().unwrap().id.mount_id, id);
    assert_eq!(s.session.as_ref().unwrap().id.uuid, first);
    assert_eq!(fs::read(renamed).unwrap(), data);
    c.send(s.generation, Request::Stop(true));
    wait(&c, |s| s.done);
    os::free_drive(&drive).unwrap();
    assert!(check(&cli, &path).unwrap().full);
    let dest = evidence.join("export");
    assert_eq!(
        export(&cli, &path, &dest, &evidence.join("manifest.jsonl")).unwrap(),
        1
    );
    assert_eq!(fs::read(dest.join("renamed.bin")).unwrap(), data);
    let wrong = VolumeRef {
        path: path.clone(),
        uuid: Uuid::new_v4(),
    };
    assert!(delete_container(&cli, &wrong).is_err());
    assert!(check(&cli, &path).unwrap().full);
    delete_container(&cli, &target).unwrap();
    assert!(!path.try_exists().unwrap());
    assert!(second.is_file());
    println!("Managed remount, busy, reconnect, secondary selection, full check and export passed");
}
