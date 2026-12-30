use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};
use uuid::Uuid;
use zd_control::*;

fn sample() -> (Session, Stats) {
    let id = Record {
        mount_manager: false,
        schema: 1,
        path: PathBuf::from("private/test.zdrive"),
        uuid: Uuid::new_v4(),
        drive: "Y:".into(),
        mount_id: Uuid::new_v4(),
        exe: "zd-windows.exe".into(),
        process: Some((3, 5)),
    };
    let stats = Stats {
        mount_manager: false,
        windows_metadata: false,
        compression_threads: 0,
        read_bytes: 0,
        write_bytes: 0,
        gpu: Default::default(),
        uuid: id.uuid,
        drive: id.drive.clone(),
        mount_id: id.mount_id,
        managed_protocol: 1,
        mapping_matches: true,
        pid: 3,
        quota: 300,
        logical: 100,
        main: 1024,
        allocated: 1024,
        host_free: 900,
        available: 100,
        handles: 0,
        latched: false,
        raw: false,
    };
    (Session::new(id, None), stats)
}
fn mounted() -> Snapshot {
    let (mut session, stats) = sample();
    session.sample(stats, SystemTime::UNIX_EPOCH);
    Snapshot {
        session: Some(session),
        ..Default::default()
    }
}
fn actions(state: &Snapshot) -> Vec<Action> {
    state.menu().into_iter().map(|r| r.action).collect()
}
#[test]
fn invalid_identity_never_authorizes_a_stop() {
    let (session, stats) = sample();
    assert!(stats.verify(&session.id, 3, (3, 5)).is_ok());
    let mut errors = [
        stats.clone(),
        stats.clone(),
        stats.clone(),
        stats.clone(),
        stats.clone(),
        stats.clone(),
        stats.clone(),
    ];
    errors[0].uuid = Uuid::new_v4();
    errors[1].mount_id = Uuid::new_v4();
    errors[2].drive = "X:".into();
    errors[3].mapping_matches = false;
    errors[4].managed_protocol = 7;
    errors[5].pid = 4;
    errors[6].mount_manager = true;
    for v in &errors {
        assert!(v.verify(&session.id, 3, (3, 5)).is_err())
    }
    assert!(stats.verify(&session.id, 4, (3, 5)).is_err());
    assert!(stats.verify(&session.id, 3, (3, 6)).is_err());
    assert!(serde_json::from_str::<Stats>(r#"{"pid":3}"#).is_err());
    assert!(serde_json::from_str::<Record>(r#"{"schema":1}"#).is_err());
}
#[test]
fn startup_stop_busy_stale_timeout_and_late_exit() {
    let (mut s, sample) = sample();
    let clock = SystemTime::UNIX_EPOCH + Duration::from_secs(2000);
    assert!(!s.stopping(false));
    assert!(!s.can_open());
    s.phase = Phase::Waiting;
    assert!(!s.stopping(false));
    s.sample(sample.clone(), clock);
    assert!(s.can_open());
    assert!(s.stopping(true));
    assert!(!s.stopping(true));
    s.sample(sample.clone(), clock + Duration::from_secs(1));
    assert_eq!(s.sampled, Some(clock));
    assert!(!s.can_open());
    s.reply("busy: 1 open handles");
    assert_eq!(s.phase, Phase::Busy);
    assert!(!s.exit_requested);
    assert!(s.can_open());
    assert!(s.stopping(true));
    s.reply("draining");
    assert!(!s.stopping(false));
    assert_eq!(s.closed(0, true), Closure::Exit);
    assert_eq!(s.closed(0, false), Closure::Reassigned);
    s.fail("timeout".into());
    assert!(!s.can_open());
    assert!(!s.exit_requested);
    assert_eq!(s.closed(0, true), Closure::Offline);
    assert_eq!(s.closed(1, true), Closure::Failed);
    s.sample(sample, clock);
    assert!(s.stopping(true));
    s.reply("");
    assert_eq!(s.phase, Phase::Stale);
    assert!(!s.stopping(true));
    assert!(!s.exit_requested);
    s.reply("draining");
    assert_eq!(s.phase, Phase::Stale);
}
#[test]
fn tray_order_and_eligibility() {
    use Action::*;
    let mut s = Snapshot::default();
    assert_eq!(actions(&s), [Show, OpenContainer, New, Settings, Exit]);
    assert!(s.reason(Mount).is_some());
    s.operation = Some("Checking…".into());
    assert_eq!(actions(&s), [Show, Progress, New, Settings, Exit]);
    assert!(s.reason(Exit).is_some());
    let mut s = mounted();
    assert_eq!(actions(&s), [Show, OpenDrive, Stop, New, Settings, Exit]);
    assert!(s.reason(New).is_none());
    assert!(s.reason(Mount).is_some());
    assert!(!s.tooltip().contains("private"));
    assert!(!s.tooltip().contains(".zdrive"));
    s.session
        .as_mut()
        .unwrap()
        .stats
        .as_mut()
        .unwrap()
        .available = 0;
    assert_eq!(
        actions(&s),
        [Show, OpenDrive, Details, Stop, New, Settings, Exit]
    );
    s.session.as_mut().unwrap().stats.as_mut().unwrap().latched = true;
    assert_eq!(actions(&s), [Show, Details, Stop, New, Settings, Exit]);
    assert!(s.reason(OpenDrive).is_some());
    assert!(s.reason(Stop).is_none());
    s.session.as_mut().unwrap().fail("wrong process".into());
    assert_eq!(actions(&s), [Show, Refresh, Details, New, Settings, Exit]);
    assert!(s.reason(Stop).is_some());
    assert!(s.reason(OpenDrive).is_some());
    assert!(s.reason(Exit).is_some());
}
#[test]
fn stats_and_appearance() {
    assert!(meter(4, 0).is_none());
    assert_eq!(meter(100, 100), Some(("100.0%".into(), 1.)));
    let (label, fraction) = meter(u64::MAX - 1, u64::MAX).unwrap();
    assert!(fraction < 1.);
    assert_eq!(label, "99.9%");
    assert_eq!(bytes(2 << 30), "2.00 GiB");
    assert_eq!(bytes(859000000), "819.2 MiB");
    assert!(compression(None, false).is_none());
    assert_eq!(compression(None, true).unwrap(), "Raw for new writes");
    let (_, mut v) = sample();
    v.available = 0;
    assert!(v.space_warning().unwrap().contains("host"));
    v.logical = v.quota;
    assert!(v.space_warning().unwrap().contains("Quota"));
    assert_eq!(Preferences::load(b"invalid"), Preferences::default());
    for opacity in [59, 60, 78, 100, 101] {
        let p = Preferences {
            opacity,
            reduce_motion: true,
            reduce_transparency: false,
        };
        assert_eq!(
            Preferences::load(&serde_json::to_vec(&p).unwrap()),
            if (60..=100).contains(&opacity) {
                p
            } else {
                Preferences::default()
            }
        );
    }
}

#[test]
fn badge_follows_host_failure_and_recovery() {
    let mut state = mounted();
    assert!(!state.failing());
    state.retry = Some(1);
    assert!(state.failing());
    state.retry = None;
    assert!(!state.failing());
    state
        .session
        .as_mut()
        .unwrap()
        .stats
        .as_mut()
        .unwrap()
        .latched = true;
    assert!(state.failing());
    state.session = None;
    state.fatal = Some("failed".into());
    assert!(state.failing());
}
