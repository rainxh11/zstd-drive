//! A single desktop clock coordinates all volumes. The controller validates
//! identity again and the CLI takes the volume lock before touching the file.
use crate::desktop::Desktop;
use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zd_control::{Request, Settings, Snapshot};

#[derive(Default)]
pub struct Maintenance {
    next: Option<Instant>,
    retry: HashMap<uuid::Uuid, Instant>,
}

impl Maintenance {
    pub fn completed(&mut self, settings: &mut Settings, state: &Snapshot) {
        let Some((uuid, path, time)) = &state.last_shrink else {
            return;
        };
        let Some(schedule) = settings.value.shrink_for(*uuid, path) else {
            return;
        };
        if schedule.last_shrink.is_some_and(|old| old >= *time) || *time < schedule.enabled_at {
            return;
        }
        let mut config = settings.value.clone();
        config.mark_shrunk(*uuid, path, *time);
        self.retry.remove(uuid);
        if let Err(err) = settings.save(config) {
            settings.error = Some(err.to_string())
        }
    }
}

impl Desktop {
    pub fn run_due(&mut self) {
        let instant = Instant::now();
        if self.maintenance.next.is_some_and(|next| instant < next) {
            return;
        }
        self.maintenance.next = Some(instant + Duration::from_secs(5));
        if self.settings.pending > 0
            || self.settings.error.is_some()
            || self.modal.is_some()
            || self.state.done
        {
            return;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let slots = std::iter::once((&self.state, &self.controller))
            .chain(self.others.iter().map(|s| (&s.state, &s.controller)));
        // Serialize periodic maintenance, including with offline recovery jobs.
        if slots
            .clone()
            .any(|(s, _)| s.operation.is_some() || s.blocked)
        {
            return;
        }
        self.maintenance
            .retry
            .retain(|_, deadline| *deadline > instant);
        for schedule in &self.settings.value.shrink {
            if !schedule.due(now) || self.maintenance.retry.contains_key(&schedule.uuid) {
                continue;
            }
            if slots.clone().any(|(s, _)| {
                s.missing
                    .as_ref()
                    .is_some_and(|v| schedule.matches(v.uuid, &v.path))
                    || s.session.as_ref().is_some_and(|v| {
                        v.id.uuid == schedule.uuid
                            || v.id
                                .path
                                .as_os_str()
                                .eq_ignore_ascii_case(schedule.path.as_os_str())
                    })
            }) {
                continue;
            }
            // Prefer the volume's own page. A user can replace its selection by
            // opening a different container without cancelling the saved schedule.
            let idle = slots
                .clone()
                .filter(|(s, _)| s.session.is_none() && s.missing.is_none() && !s.done);
            let Some((state, controller)) = idle
                .clone()
                .find(|(s, _)| {
                    s.selected
                        .as_ref()
                        .is_some_and(|v| schedule.matches(v.info.uuid, &v.path))
                })
                .or_else(|| idle.into_iter().next())
            else {
                continue;
            };
            self.maintenance
                .retry
                .insert(schedule.uuid, instant + Duration::from_secs(300));
            controller.send(
                state.generation,
                Request::Due(schedule.path.clone(), schedule.uuid),
            );
            break;
        }
    }
}
