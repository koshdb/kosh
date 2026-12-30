use super::*;
use database_domain::{ConnectionProfile, SessionActivity};

fn detail(state: &str, slots: Option<(usize, usize)>) -> String {
    match slots {
        Some((used, limit)) if used > limit => format!("{state} · Limit {limit} reached"),
        Some((used, limit)) => format!("{state} · {used} of {limit} reserved"),
        None => state.into(),
    }
}

fn activity_detail(
    engine: &EngineKind,
    activity: SessionActivity,
    slots: Option<(usize, usize)>,
) -> String {
    let label = activity_label(activity);
    // Reservations count profiles. The MongoDB SDK also monitors the topology.
    if *engine == EngineKind::MongoDb
        && !matches!(
            activity,
            SessionActivity::Released | SessionActivity::Unavailable
        )
    {
        return detail(&format!("{label} + monitor"), slots);
    }
    detail(label, slots)
}

fn activity_label(activity: SessionActivity) -> &'static str {
    match activity {
        SessionActivity::Ready => "Session open",
        SessionActivity::Browsing => "Browsing",
        SessionActivity::Released => "Idle · Socket released",
        SessionActivity::Pinned => "Kept open for commands",
        SessionActivity::Busy => "Busy",
        SessionActivity::Unavailable => "Unavailable",
    }
}

impl KoshWorkspace {
    fn session_profile(&self, id: Uuid) -> Option<&ConnectionProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub(super) fn session_name(&self, id: Uuid) -> &str {
        self.session_profile(id)
            .map_or("Connection", |p| p.name.as_str())
    }

    fn session_open(&self, id: Uuid) -> bool {
        self.closing_ids.contains(&id)
            || self.connecting_ids.contains_key(&id)
            || self.manager.is_connected(id)
    }

    pub(super) fn session_rows(&self) -> Vec<Row> {
        let mut profiles: Vec<_> = self
            .profiles
            .iter()
            .filter(|p| !p.hidden || self.show_hidden_connections || self.session_open(p.id))
            .collect();
        profiles.sort_by_key(|p| !self.session_open(p.id));
        profiles
            .into_iter()
            .map(|p| {
                let state = if self.closing_ids.contains(&p.id) {
                    "Disconnecting…"
                } else if self.connecting_ids.contains_key(&p.id) {
                    "Connecting…"
                } else if self.manager.is_connected(p.id) {
                    "Session open"
                } else {
                    "Offline"
                };
                Row {
                    title: format!("{} · {}", p.name, p.engine.short_badge()),
                    detail: detail(state, self.manager.server_usage(p)),
                    icon: engine_icon(&p.engine),
                    action: if self.closing_ids.contains(&p.id) {
                        Choice::Open(Page::Sessions)
                    } else {
                        Choice::Open(Page::Session(p.id))
                    },
                }
            })
            .collect()
    }

    pub(super) fn session_actions(&self, id: Uuid) -> Vec<Row> {
        let action = if self.session_open(id) {
            Row {
                title: "Disconnect…".into(),
                detail: "Free this profile’s slot".into(),
                icon: IconName::Close,
                action: Choice::Open(Page::Disconnect(id)),
            }
        } else {
            Row {
                title: "Connect".into(),
                detail: if self
                    .session_profile(id)
                    .is_some_and(|p| p.engine == EngineKind::MongoDb)
                {
                    "Also opens a monitor per server"
                } else {
                    "Open a session"
                }
                .into(),
                icon: IconName::Database,
                action: Choice::Connect(id),
            }
        };
        let mut rows = vec![action];
        if self.manager.is_connected(id)
            && !self.closing_ids.contains(&id)
            && !self.connecting_ids.contains_key(&id)
        {
            rows.push(Row {
                title: "Reconnect…".into(),
                detail: "Close first, then open a fresh session".into(),
                icon: IconName::Database,
                action: Choice::Open(Page::Reconnect(id)),
            });
        }
        rows.extend([
            Row {
                title: "Edit profile".into(),
                detail: "Connection settings".into(),
                icon: IconName::Settings2,
                action: Choice::Edit(id),
            },
            Row {
                title: "All sessions".into(),
                detail: "Back".into(),
                icon: IconName::ChevronLeft,
                action: Choice::Open(Page::Sessions),
            },
        ]);
        rows
    }

    pub(super) fn disconnect_choices(&self, id: Uuid, reconnect: bool) -> Vec<Row> {
        vec![
            Row {
                title: "Cancel".into(),
                detail: "Keep session open".into(),
                icon: IconName::ChevronLeft,
                action: Choice::Cancel,
            },
            Row {
                title: if reconnect { "Reconnect" } else { "Disconnect" }.into(),
                detail: if reconnect {
                    "Keep tabs open without rerunning SQL"
                } else {
                    "Finish active work and close for all tabs"
                }
                .into(),
                icon: if reconnect {
                    IconName::Database
                } else {
                    IconName::Close
                },
                action: if reconnect {
                    Choice::Reconnect(id)
                } else {
                    Choice::End(id)
                },
            },
        ]
    }

    pub(in crate::workspace) fn refresh_sessions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.as_ref().is_none_or(|s| s.page != Page::Sessions) {
            return;
        }
        let selected = self
            .sheet
            .as_ref()
            .and_then(|sheet| sheet.rows.get(sheet.selected))
            .and_then(|row| match row.action {
                Choice::Open(Page::Session(id)) => Some(id),
                _ => None,
            });
        self.open_sheet(Page::Sessions, window, cx);
        if let Some(sheet) = &mut self.sheet
            && let Some(index) = sheet.rows.iter().position(
                |row| matches!(row.action, Choice::Open(Page::Session(id)) if Some(id) == selected),
            )
        {
            sheet.selected = index;
        }
    }

    // Check local state only on demand. Never ping a database to draw the UI.
    pub(super) fn read_session_activity(
        &self,
        snapshot: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for profile in &self.profiles {
            let id = profile.id;
            if self.connecting_ids.contains_key(&id) {
                continue;
            }
            let Some(session) = self.manager.get_session(id) else {
                continue;
            };
            let manager = self.manager.clone();
            self.spawn_workspace_task(window, cx, async move |this, cx| {
                let probe = session.clone();
                let state =
                    run_on_tokio(manager.runtime(), async move { Ok(probe.activity().await) })
                        .await
                        .unwrap_or(SessionActivity::Unavailable);
                let _ = this.update_in(cx, |this, _, cx| {
                    let Some(sheet) = &mut this.sheet else { return };
                    if sheet.id != snapshot
                        || !manager
                            .get_session(id)
                            .is_some_and(|current| Arc::ptr_eq(&session, &current))
                    {
                        return;
                    }
                    if let Some(row) = sheet.rows.iter_mut().find(|row| {
                        matches!(row.action, Choice::Open(Page::Session(target)) if target == id)
                    }) && let Some(p) = this.profiles.iter().find(|p| p.id == id) {
                        row.detail = activity_detail(&p.engine, state, manager.server_usage(p));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_mongo_monitor_from_a_second_profile() {
        let active = activity_detail(
            &EngineKind::MongoDb,
            SessionActivity::Browsing,
            Some((1, 1)),
        );
        assert_eq!(active, "Browsing + monitor · 1 of 1 reserved");
        for state in [SessionActivity::Unavailable, SessionActivity::Released] {
            assert!(!activity_detail(&EngineKind::MongoDb, state, None).contains("monitor"));
        }
        assert_eq!(
            activity_detail(&EngineKind::MySql, SessionActivity::Busy, None),
            "Busy"
        );
    }

    #[test]
    fn slots_are_distinct_from_physical_connections() {
        assert_eq!(
            detail(activity_label(SessionActivity::Released), Some((1, 1))),
            "Idle · Socket released · 1 of 1 reserved"
        );
        assert_eq!(detail("Offline", Some((1, 1))), "Offline · 1 of 1 reserved");
        assert_eq!(detail("Session open", None), "Session open");
    }
}
