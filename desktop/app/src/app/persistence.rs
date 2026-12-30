//! Native chat history. Keep one writer at a time, including Delete and
//! Undo. A failed write retains its exact, display-only snapshot by chat ID.
use super::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveState {
    Empty,
    Saving,
    Saved,
    Failed,
}

#[derive(Default)]
pub(super) struct Persistence {
    pub(super) saved: bool,
    pub(super) mutating: bool,
    pending: Option<Arc<StoredSession>>,
    failed: Vec<Arc<StoredSession>>,
    list_version: u64,
    closing: Option<u64>,
    warned: bool,
}

impl ConsApp {
    pub fn save_state(&self) -> SaveState {
        if self.persistence.pending.is_some() {
            SaveState::Saving
        } else if self.save_failed(&self.current_id) {
            SaveState::Failed
        } else if self.persistence.saved {
            SaveState::Saved
        } else {
            SaveState::Empty
        }
    }

    pub fn save_error(&self) -> Option<&'static str> {
        (self.save_state() == SaveState::Failed)
            .then_some("Latest changes are only in this window. Check storage and retry.")
    }

    pub fn save_failed(&self, id: &str) -> bool {
        self.unsaved(id).is_some()
    }

    pub(super) fn unsaved(&self, id: &str) -> Option<&Arc<StoredSession>> {
        self.persistence.failed.iter().find(|s| s.id == id)
    }

    pub(super) fn writing(&self) -> bool {
        self.persistence.pending.is_some() || self.persistence.mutating
    }

    pub(super) fn reload_sessions(&mut self, cx: &mut Ctx<Msg>) {
        self.persistence.list_version += 1;
        let version = self.persistence.list_version;
        self.call(cx, move |b| {
            let rows = b.list_sessions();
            let health = rows.is_err().then(|| b.session_store_health());
            Msg::Sessions(version, rows, health)
        });
    }

    pub(super) fn accept_list(
        &mut self,
        version: u64,
        rows: Result<Vec<SessionMeta>, String>,
        health: Option<SessionStoreHealth>,
    ) {
        // A slower refresh must never replace a newer post-save or delete list.
        if version != self.persistence.list_version {
            return;
        }
        self.health = health;
        self.sessions = match rows {
            Ok(rows) => Load::Ready(rows),
            Err(e) => Load::Wrong(e),
        };
        self.show_unsaved();
    }

    fn show_unsaved(&mut self) {
        let Load::Ready(rows) = &mut self.sessions else {
            return;
        };
        for s in &self.persistence.failed {
            rows.retain(|row| row.id != s.id);
            rows.insert(
                0,
                SessionMeta {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    updated_ms: s.updated_ms,
                    provider: s.runtime.as_ref().and_then(|rt| rt.provider.clone()),
                },
            );
        }
    }

    pub(super) fn save(&mut self, cx: &mut Ctx<Msg>) {
        if self.backend.is_some() {
            if let Some(mut s) = self.stored() {
                s.updated_ms = util::now_ms();
                self.start_save(Arc::new(s), cx);
            }
        }
    }

    fn start_save(&mut self, snapshot: Arc<StoredSession>, cx: &mut Ctx<Msg>) {
        // Retrying is a new write. A warning for its predecessor must not
        // let the next close abandon this attempt without waiting for it.
        self.persistence.warned = false;
        self.persistence.pending = Some(snapshot.clone());
        self.call(cx, move |b| Msg::Saved(b.save_session((*snapshot).clone())));
    }

    pub(super) fn retry_save(&mut self, cx: &mut Ctx<Msg>) {
        if !self.busy() {
            if let Some(snapshot) = self.unsaved(&self.current_id).cloned() {
                self.start_save(snapshot, cx);
            }
        }
    }

    pub(super) fn saved(&mut self, result: Result<(), String>, cx: &mut Ctx<Msg>) {
        let Some(snapshot) = self.persistence.pending.take() else {
            return;
        };
        self.persistence.failed.retain(|s| s.id != snapshot.id);
        if result.is_ok() {
            self.persistence.saved = true;
            self.reload_sessions(cx);
        } else {
            // No path, tool activity or provider diagnostics in the transcript.
            self.persistence.failed.push(snapshot);
            self.show_unsaved();
            self.flash_error();
        }
    }

    pub fn close_warning(&self) -> Option<&'static str> {
        self.persistence
            .warned
            .then_some(if self.stream.is_some() || self.writing() {
                "Still waiting. Close again to quit and risk losing recent changes."
            } else {
                "Some chats are unsaved. Retry saving or close again to discard unsaved changes."
            })
    }

    fn warn_before_close(&mut self) {
        self.persistence.closing = None;
        self.persistence.warned = true;
        self.place = Place::Chat;
        self.menu = None;
    }

    pub(super) fn request_close(&mut self, cx: &mut Ctx<Msg>) -> bool {
        if self.persistence.warned {
            return true;
        }
        if self.stream.is_none() && !self.writing() {
            if self.persistence.failed.is_empty() {
                return true;
            }
            self.warn_before_close();
        } else if self.persistence.closing.is_none() {
            // Let the normal terminal path distinguish a sealed answer, a
            // visible partial reply and an unsent draft. Never race the writer.
            let serial = self.bump();
            self.persistence.closing = Some(serial);
            if let Some(stream) = self.stream.as_ref().filter(|s| s.outcome.is_none()) {
                stream.cancel.cancel();
            }
            cx.after(Duration::from_secs(30), Msg::CloseTimeout(serial));
        }
        false
    }

    pub(super) fn close_timeout(&mut self, serial: u64) {
        if self.persistence.closing == Some(serial) {
            self.warn_before_close();
        }
    }

    pub(super) fn finish_close(&mut self, cx: &mut Ctx<Msg>) {
        if self.stream.is_some() || self.writing() {
            return;
        }
        if self.persistence.failed.is_empty() {
            self.persistence.warned = false;
            if self.persistence.closing.take().is_some() {
                cx.quit();
            }
        } else if self.persistence.closing.is_some() {
            self.warn_before_close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SaveState;

    // Exercise Wisp's close hook and drive write acknowledgements in a
    // deterministic order. No live backend, user files or model requests.
    struct Window(ConsApp, Option<bool>);

    impl App for Window {
        type Message = Msg;

        fn view(&self, _: WindowId) -> Element<Msg> {
            spacer()
        }

        fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
            match msg {
                Msg::Ignore => self.1 = Some(self.0.close_requested(WindowId::MAIN, cx)),
                other => self.0.update(other, cx),
            }
        }
    }

    fn window(app: ConsApp) -> Headless<Window> {
        Headless::new(Window(app, None), WindowOptions::new("History"), 1.0)
    }

    fn pending() -> ConsApp {
        let mut app = ConsApp::new(None, None, false, 0);
        app.status.provider = "local".into();
        app.sessions = Load::Ready(vec![]);
        app.entries.push(Entry::User {
            content: "Displayed text and a private attachment body".into(),
            display: "Displayed text".into(),
            attachments: vec![],
        });
        app.persistence.pending = Some(Arc::new(app.stored().unwrap()));
        app
    }

    #[test]
    fn close_waits_for_the_write_and_ignores_late_list_refreshes() {
        let mut w = window(pending());
        w.send(Msg::Ignore);
        assert_eq!(w.app().1, Some(false));
        assert_eq!(w.app().0.save_state(), SaveState::Saving);
        w.send(Msg::Open("other".into()));
        w.send(Msg::Send);
        w.send(Msg::Delete(w.app().0.current_id.clone()));
        assert!(w.app().0.job.is_none() && w.app().0.stream.is_none());
        w.send(Msg::Saved(Ok(())));
        assert_eq!(w.app().0.save_state(), SaveState::Saved);
        assert!(w.app().0.persistence.closing.is_none());
        w.send(Msg::Sessions(1, Ok(vec![]), None));
        w.send(Msg::Sessions(0, Err("stale".into()), None));
        assert_eq!(w.app().0.sessions, Load::Ready(vec![]));
        w.send(Msg::Saved(Err("unexpected".into())));
        w.send(Msg::Ignore);
        assert_eq!(w.app().1, Some(true));
    }

    #[test]
    fn failed_save_stays_with_its_chat_and_retry_keeps_the_exact_snapshot() {
        let mut app = pending();
        let expected = app.persistence.pending.clone().unwrap();
        let id = expected.id.clone();
        let snap = Snap {
            status: app.status.clone(),
            providers: vec![],
            models: Ok(vec![]),
        };
        let mut other = (*expected).clone();
        other.id = "other".into();
        app.draft = "Unsent".into();
        let mut w = window(app);
        w.send(Msg::Ignore);
        w.send(Msg::Saved(Err("private OS diagnostic".into())));
        assert!(!w.app().0.save_error().unwrap().contains("private"));
        assert!(w.app().0.close_warning().is_some());
        w.send(Msg::Sessions(0, Ok(vec![]), None));
        assert!(
            matches!(&w.app().0.sessions, Load::Ready(rows) if rows.len() == 1 && rows[0].id == id)
        );
        for session in [other, (*expected).clone()] {
            w.send(Msg::JobDone {
                job: Job::Open(session.id.clone()),
                snap: snap.clone(),
                error: None,
                session: Some(Box::new(session)),
            });
            assert!(w.app().0.save_failed(&id));
            if w.app().0.current_id != id {
                assert_eq!(w.app().0.save_state(), SaveState::Saved);
                w.send(Msg::RetrySave);
                assert!(!w.app().0.writing());
            }
        }
        w.send(Msg::Tools(true));
        w.send(Msg::RetrySave);
        assert_eq!(w.app().0.persistence.pending.as_ref(), Some(&expected));
        assert!(w.app().0.close_warning().is_none());
        assert_eq!(expected.messages[0].content, "Displayed text");
        assert_eq!(w.app().0.draft, "Unsent");
        w.send(Msg::Saved(Ok(())));
        assert!(!w.app().0.save_failed(&id));
        assert!(w.app().0.close_warning().is_none());
        assert_eq!(w.app().0.save_state(), SaveState::Saved);
    }

    #[test]
    fn unresolved_failure_and_stalled_writes_require_an_explicit_second_close() {
        for stalled in [false, true] {
            let mut w = window(pending());
            if !stalled {
                w.send(Msg::Saved(Err("disk full".into())));
            }
            w.send(Msg::Ignore);
            assert_eq!(w.app().1, Some(false));
            if stalled {
                let serial = w.app().0.persistence.closing.unwrap();
                w.send(Msg::CloseTimeout(serial + 1));
                assert!(w.app().0.close_warning().is_none());
                w.send(Msg::CloseTimeout(serial));
            }
            assert!(w.app().0.close_warning().is_some());
            w.send(Msg::Ignore);
            assert_eq!(w.app().1, Some(true));
        }
    }

    #[test]
    fn close_uses_the_interruption_path_without_saving_drafts_or_activity() {
        for text in ["visible", "  "] {
            let mut app = ConsApp::new(None, None, false, 0);
            app.status.provider = "local".into();
            app.local.confirmed = true;
            app.draft = "Question".into();
            let mut w = window(app);
            w.send(Msg::Send);
            let id = w.app().0.stream.as_ref().unwrap().request_id.clone();
            w.send(Msg::Events(vec![
                WindowEvent::Reply(RequestEvent::Chat {
                    request_id: id.clone(),
                    event: StreamEvent::Thought("private".into()),
                }),
                WindowEvent::Reply(RequestEvent::Chat {
                    request_id: id.clone(),
                    event: StreamEvent::Token(text.into()),
                }),
            ]));
            w.send(Msg::Ignore);
            assert_eq!(w.app().1, Some(false));
            assert!(w.app().0.stream.as_ref().unwrap().cancel.is_cancelled());
            w.send(Msg::Events(vec![WindowEvent::Reply(RequestEvent::Status(
                RequestEnd {
                    request_id: id,
                    status: w.app().0.status.clone(),
                    stopped: true,
                    local: Default::default(),
                },
            ))]));
            if text.trim().is_empty() {
                assert!(w.app().0.stored().is_none());
            } else {
                let session = w.app().0.stored().unwrap();
                assert_eq!(session.messages.len(), 2);
                assert!(
                    session.messages[1]
                        .content
                        .starts_with(&format!("{text}{INTERRUPTED}"))
                );
                assert!(session.messages[1].thinking.is_none());
            }
        }
    }
}
