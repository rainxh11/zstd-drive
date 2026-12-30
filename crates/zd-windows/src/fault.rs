//! Debug-only fault controls bound to this fixture's writer.
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use zd_core as z;
pub fn counters(e: &z::Engine) -> serde_json::Value {
    let (_, bytes, syncs) = e.store().counters();
    serde_json::json!({"main_write_bytes":bytes,"wal_write_bytes":0,"syncs":syncs})
}
pub fn command(msg: &str, run: &str, uuid: &str, e: &mut z::Engine) -> Option<String> {
    if msg == "hit" {
        return Some(e.store().counters().0.to_string());
    }
    let prefix = format!("arm {run} {uuid} ");
    let (point, count) = msg.strip_prefix(&prefix)?.split_once(' ')?;
    let count = count.parse::<usize>().ok().filter(|&n| n > 0)?;
    if e.store().counters().0 != 0 || e.hooks.fault.is_some() {
        return Some("already armed".into());
    }
    let id = match point {
        "full" => 1,
        "write" => 2,
        "sync" => 3,
        "checkpoint" => 4,
        "deny" => 5,
        _ => {
            let marker = format!("paused {run} {uuid} {point}");
            let point = point.to_owned();
            let left = AtomicUsize::new(count);
            e.hooks.fault = Some(Box::new(move |at| {
                if format!("{at:?}") == point && left.fetch_sub(1, SeqCst) == 1 {
                    use std::io::Write;
                    let mut stdout = std::io::stdout().lock();
                    writeln!(stdout, "{marker}")?;
                    stdout.flush()?;
                    drop(stdout);
                    // A lost supervisor must not leave the callback parked forever.
                    std::thread::park_timeout(std::time::Duration::from_secs(30));
                    return Err(z::StoreError::Latched);
                }
                Ok(())
            }));
            return Some("armed".into());
        }
    };
    e.arm(id, count);
    Some("armed".into())
}
