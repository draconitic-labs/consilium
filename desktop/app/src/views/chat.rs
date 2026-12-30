//! Chat: the saved chats in the index column at the left, the conversation
//! and the message box beside it. An empty chat shows the field's iris with
//! the name under it and two notes on what a message would go to.

use super::parts::*;
use super::{activity, catalog, local};
use crate::app::LocalMsg;
use crate::app::{ConsApp, Entry, INTERRUPTED, Load, MenuKind, Msg, SaveState};
use crate::backend::MathStatus;
use crate::tokens::*;
use crate::util;
use crate::widgets::beacon::Phase;
use crate::widgets::button::{filled, outlined, picker, quiet};
use crate::widgets::composer::chat_input;
use crate::widgets::dock::Standing;
use crate::widgets::field_view::{AgentMark, StageNote, backing, iris_notes, iris_title};
use crate::widgets::follow::follow;
use crate::widgets::pill::pill;
use crate::widgets::rows::session_row;
use crate::widgets::{Glyph, toggle};
use wisp::prelude::*;

// Answer and code copy keys are positive.
const REVIEW_COPY: u64 = 0;

pub fn body(app: &ConsApp) -> Element<Msg> {
    if !app.sidebar {
        return main(app);
    }
    row![
        index_column(app.field.clone(), index(app)),
        main(app).fill()
    ]
    .align(Align::Stretch)
    .fill()
}

fn index(app: &ConsApp) -> Element<Msg> {
    let new_chat = row![
        quiet("New chat")
            .lead(Glyph::Plus)
            .on_press_if(!app.busy(), Msg::NewChat)
            .el(),
        spacer(),
        txt("Ctrl N", SIZE_XS, Weight::Regular, INK_3),
        gap(S2),
    ]
    .align(Align::Center)
    .fill_width();
    let search = text_input(app.search.clone())
        .placeholder("Search chats")
        .on_input(Msg::Search)
        .el()
        .fill_width();
    let list: Element<Msg> = match &app.sessions {
        Load::Waiting => placeholder("Loading chats"),
        Load::Wrong(e) => {
            let mut actions = vec![outlined("Try again").on_press(Msg::ReloadSessions).el()];
            if app.health.as_ref().is_some_and(|h| h.backup_available) {
                actions.push(
                    quiet("Restore the backup")
                        .on_press(Msg::RestoreBackup)
                        .el(),
                );
            }
            col![
                txt(
                    "Saved chats could not be read.",
                    SIZE_S,
                    Weight::SemiBold,
                    INK
                ),
                mono_txt(e.trim(), SIZE_XS, INK_2),
                Flex::new(Axis::Horizontal, actions).gap(S2).wrap(),
            ]
            .gap(S2)
            .padding(Insets::new(S2, S1, S2, S1))
            .into()
        }
        Load::Ready(all) => {
            let q = app.search.trim().to_lowercase();
            let shown: Vec<_> = all
                .iter()
                .filter(|m| q.is_empty() || m.title.to_lowercase().contains(&q))
                .collect();
            if all.is_empty() {
                placeholder("No chats yet.")
            } else if shown.is_empty() {
                col![
                    placeholder(&format!("No chats match “{}”.", app.search.trim())),
                    row![quiet("Clear search").on_press(Msg::ClearSearch).el()]
                ]
                .into()
            } else {
                let mut rows: Vec<Element<Msg>> = Vec::new();
                let mut group = "";
                for m in shown {
                    let failed = app.save_failed(&m.id);
                    let g = util::day_group(m.updated_ms, app.utc_offset_s);
                    if g != group {
                        group = g;
                        let top = if rows.is_empty() { 0.0 } else { S4 };
                        rows.push(
                            container(region_rule(g))
                                .padding(Insets::new(top, S3, S2, S3))
                                .into(),
                        );
                    }
                    rows.push(
                        session_row(
                            m.title.clone(),
                            if failed {
                                "Not saved".into()
                            } else {
                                util::rel_time(m.updated_ms)
                            },
                            m.id == app.current_id,
                            Msg::Open(m.id.clone()),
                            (!failed && !app.busy()).then(|| Msg::Delete(m.id.clone())),
                        )
                        .el()
                        .key(m.id.clone()),
                    );
                }
                scroll(Flex::new(Axis::Vertical, rows).el().fill_width())
                    .el()
                    .fill()
            }
        }
    };
    let mut parts = vec![new_chat, list.fill(), search];
    if let Some(d) = &app.deleted {
        parts.push(
            row![
                txt(
                    format!("Deleted “{}”.", d.title),
                    SIZE_XS,
                    Weight::Regular,
                    INK_2
                )
                .no_wrap()
                .el()
                .fill_width(),
                quiet("Undo").on_press(Msg::Undo).el()
            ]
            .gap(S2)
            .fill_width(),
        );
    }
    Flex::new(Axis::Vertical, parts)
        .gap(S2)
        .padding(Insets::new(S3, S3, S3, S3))
        .el()
        .fill()
}

pub fn main(app: &ConsApp) -> Element<Msg> {
    let empty = app.entries.is_empty() && app.stream.is_none();
    let upper: Element<Msg> = if empty {
        col![spacer(), iris_title(app.field.clone()).el(), gap(S6)].fill()
    } else {
        col![
            head_of_column(chat_station(app)),
            follow(transcript(app), app.follow_serial)
                .disclosures(
                    app.open_reasoning.len() + app.open_details.len() + app.open_original.len()
                )
                .el()
                .fill()
        ]
        .fill()
    };
    let lower = match &app.review {
        Some(draft) => review_editor(draft, app.copied == Some(REVIEW_COPY)),
        None if app.choosing_engine() => local::choose(app),
        None if let Some(mode) = app.local.warning => local::warning(mode),
        None if let Some(card) = &app.local.approval => local::approval(app, card),
        None => composer(app),
    };
    let content = if let Some(warning) = app.close_warning() {
        col![
            container(txt(warning, SIZE_S, Weight::Medium, ATTENTION))
                .background(GROUND)
                .padding(Insets::new(S2, S6, S2, S6))
                .el()
                .fill_width(),
            upper.fill(),
            lower
        ]
        .fill()
    } else {
        col![upper.fill(), lower].fill()
    };
    let mut layers = Vec::new();
    if empty {
        layers.push(
            iris_notes(
                app.field.clone(),
                if app.choosing_engine() {
                    None
                } else {
                    stage_note(app)
                },
                agent_marks(app),
            )
            .el(),
        );
    } else {
        layers.push(backing(app.field.clone(), COLUMN_W + S10 * 2.0).el());
    }
    layers.push(content);
    DropTarget::new(Stack::new(layers).el().fill())
        .on_drop(Msg::Dropped)
        .el()
        .fill()
}

/// Keep the route and model beside the save state. The current phase
/// stays visible in the top bar even when the user switches to Agents.
fn chat_station(app: &ConsApp) -> Element<Msg> {
    let mut title = app
        .provider()
        .map(ConsApp::route_name)
        .unwrap_or_else(|| app.status.provider.clone());
    if app.is_local() && app.study && !app.tools {
        title.push_str(" · Study");
    }
    let phase = if app.activity_label().is_some() {
        Phase::Working
    } else {
        Phase::Rest
    };
    let heading = station(
        phase,
        app.motion,
        40.0,
        &title,
        None,
        &activity::model_name(app),
    );
    let status = match app.save_state() {
        SaveState::Saved if app.stream.is_none() => pill("Saved", INK_3, false).el(),
        SaveState::Saving => pill("Saving", CORONA, true).el(),
        SaveState::Failed => pill("Not saved", WRONG, true).el(),
        _ => return heading,
    };
    let line = row![heading.fill_width(), status]
        .gap(S2)
        .align(Align::Center)
        .fill_width();
    if let Some(error) = app.save_error() {
        col![
            line,
            row![
                txt(error, SIZE_S, Weight::Regular, WRONG).el().fill_width(),
                outlined("Retry save")
                    .on_press_if(!app.busy(), Msg::RetrySave)
                    .el()
            ]
            .gap(S3)
            .align(Align::Center)
            .fill_width()
        ]
        .gap(S2)
        .fill_width()
    } else {
        line
    }
}

/// Describe the active package before the first message. Model capability
/// is independent of this chat's computer access.
fn stage_note(app: &ConsApp) -> Option<StageNote> {
    if app.status.provider.is_empty() {
        return None;
    }
    let local = app.is_local();
    let title = match app.provider() {
        _ if local => "Local agent".to_string(),
        Some(p) => ConsApp::route_name(p),
        None => app.status.provider.clone(),
    };
    let model = match app.model() {
        _ if !local => app.model_label(),
        Some(m) if m.unsupported_file() => "View only · see requirements below".into(),
        Some(m) if let Some(d) = catalog::package(m) => {
            let kind = if d.tools && !app.tools {
                if catalog::experimental(d) {
                    "Experimental · Tools off"
                } else {
                    "Supports tools"
                }
            } else {
                catalog::capability(d)
            };
            if m.long_document() {
                format!("{kind} · Documents")
            } else {
                kind.to_owned()
            }
        }
        Some(m) if m.id.starts_with("http") => "Chat · connected server".into(),
        Some(_) => "Chat · runs on this computer".into(),
        None if app.local_issue().is_some() => "Saved choice unavailable".into(),
        None => "Checking local models".into(),
    };
    let mut facts: Vec<(String, String)> = Vec::new();
    let mut fact = |k: &str, v: String| facts.push((k.to_string(), v));
    if local {
        if let Load::Ready(_) = &app.models {
            if let Some(m) = app.model() {
                if let Some(d) = m.local.as_ref().filter(|d| !d.runtime.is_empty()) {
                    fact(
                        "Engine",
                        if d.loaded {
                            format!("{} · loaded", app.engine().label())
                        } else {
                            app.engine().label().into()
                        },
                    );
                }
                if let Some(d) = catalog::package(m).filter(|d| !d.format.is_empty()) {
                    fact("Weights", d.format.clone());
                }
            }
        }
    } else if let Some(p) = app.provider().filter(|p| !p.vendor.is_empty()) {
        fact("Runs at", p.vendor.clone());
    }
    fact("Context", activity::context_value(app));
    if local && (app.study || app.customized) {
        fact("Prompt", activity::prompt_mode(app));
    }
    if let Some(e) = app.effort_label() {
        fact("Effort", e);
    }
    if app.supports_tools() {
        if local {
            fact("Access", app.local.access.settings().mode.label().into())
        } else {
            fact("Tools", if app.tools { "On" } else { "Off" }.into());
        }
    }
    Some(StageNote {
        title,
        model,
        facts,
    })
}

/// The agents at work on this computer for the iris chart: those waiting
/// for you first, then those working, then the idle, each newest first.
pub fn agent_marks(app: &ConsApp) -> Vec<AgentMark> {
    let Load::Ready(list) = &app.agents else {
        return Vec::new();
    };
    let mut running: Vec<_> = list.iter().filter(|a| a.status != "done").collect();
    let rank = |s: Standing| match s {
        Standing::Waiting => 0,
        Standing::Working => 1,
        _ => 2,
    };
    running.sort_by_key(|a| {
        (
            rank(Standing::of(&a.status)),
            std::cmp::Reverse(a.updated_ms.or(a.started_ms)),
        )
    });
    running
        .into_iter()
        .map(|a| AgentMark {
            name: crate::util::short_path(a.name.trim_start_matches('#').trim()),
            standing: Standing::of(&a.status),
            when: a
                .updated_ms
                .or(a.started_ms)
                .map(util::rel_time)
                .unwrap_or_default(),
        })
        .collect()
}

fn transcript(app: &ConsApp) -> Element<Msg> {
    let mut items: Vec<Element<Msg>> = Vec::new();
    let last = app.last_result();
    for (i, e) in app.entries.iter().enumerate() {
        items.push(match e {
            Entry::User {
                display,
                attachments,
                ..
            } => user_bubble(
                display,
                &attachments
                    .iter()
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>(),
            ),
            Entry::Assistant {
                content,
                thinking,
                preview,
                stats,
                ..
            } => {
                let parts = activity::disclosure(
                    app,
                    i,
                    thinking.as_deref(),
                    preview,
                    stats.as_deref(),
                    false,
                );
                assistant(app, i, content, parts)
            }
            Entry::Wrong { title, detail, .. } => wrong(
                title,
                detail,
                (last == Some(i) && app.can_retry()).then_some(Msg::Retry),
            ),
            Entry::Stopped { detail, .. } => {
                let mut parts = vec![note(&format!("Stopped. {detail}"))];
                if last == Some(i) && app.can_retry() {
                    parts.push(row![outlined("Retry").on_press(Msg::Retry).el()].into());
                }
                Flex::new(Axis::Vertical, parts).gap(S2).el().fill_width()
            }
            Entry::Activity { stats, preview } => {
                let parts = activity::disclosure(app, i, None, preview, Some(stats), false);
                Flex::new(Axis::Vertical, parts).gap(S2).el().fill_width()
            }
            Entry::Note(t) => note(t),
        });
    }
    if let Some(s) = &app.stream {
        let mut parts = activity::disclosure(
            app,
            s.user_index + 1,
            Some(&s.thinking),
            &s.run.preview,
            None,
            true,
        );
        if !s.text.is_empty() {
            parts.extend(blocks(&s.text, u64::MAX - 1000, None));
        }
        if s.stop_timed_out {
            parts.push(note(
                "Still waiting for the provider to stop. You can try Stop again.",
            ));
        }
        items.push(Flex::new(Axis::Vertical, parts).gap(S3).el().fill_width());
    }
    column_of(items, Insets::new(S8, S6, S8, S6))
}

fn assistant(app: &ConsApp, i: usize, content: &str, mut parts: Vec<Element<Msg>>) -> Element<Msg> {
    let (answer, stopped) = match content.rfind(INTERRUPTED) {
        Some(at) => (&content[..at], Some(&content[at + INTERRUPTED.len()..])),
        None => (content, None),
    };
    let key = (i as u64 + 1) << 16;
    parts.extend(blocks(answer, key, app.copied));
    if let Entry::Assistant {
        math: Some(check), ..
    } = &app.entries[i]
    {
        let (label, color) = match check.status {
            MathStatus::Verified => ("Equation checked", CORONA),
            MathStatus::Mismatch => ("Equation mismatch", ATTENTION),
            MathStatus::Unchecked => ("Equation unchecked", INK_2),
        };
        parts.push(barred(
            txt(
                format!("{label} · {}", check.detail),
                SIZE_S,
                Weight::Medium,
                color,
            )
            .into(),
            color,
        ));
        if let Some(original) = &check.original {
            let open = app.open_original.contains(&i);
            let original_key = key + (1 << 15);
            parts.push(
                row![
                    quiet(if open {
                        "Hide original answer"
                    } else {
                        "Show original answer"
                    })
                    .on_press(Msg::ToggleOriginal(i))
                    .el()
                ]
                .into(),
            );
            if open {
                parts.extend(blocks(original, original_key, app.copied));
                parts.push(
                    row![
                        quiet(if app.copied == Some(original_key) {
                            "Copied"
                        } else {
                            "Copy original"
                        })
                        .lead(Glyph::Copy)
                        .on_press(Msg::Copy(original.clone(), original_key))
                        .el()
                    ]
                    .into(),
                );
            }
        }
    }
    if let Some(why) = stopped {
        parts.push(
            // Said in words, in the second ink: amber is kept for what
            // waits for the user.
            barred(
                txt(
                    format!("Interrupted. {}", why.trim()),
                    SIZE_S,
                    Weight::Medium,
                    INK_2,
                )
                .into(),
                EDGE,
            ),
        );
    }
    if stopped.is_some() && app.last_result() == Some(i) && app.can_continue() {
        parts.push(
            row![
                outlined("Draft continuation")
                    .on_press(Msg::DraftContinuation)
                    .el()
            ]
            .into(),
        );
    }
    // Copying is a small mark at the reply's foot; it says so once done.
    let copy = if app.copied == Some(key) {
        "Copied"
    } else {
        ""
    };
    let mut actions = vec![
        quiet(copy)
            .lead(Glyph::Copy)
            .on_press(Msg::Copy(answer.trim().to_string(), key))
            .access_name("Copy answer")
            .el(),
    ];
    if app.review_pair(i).is_some() {
        actions.push(
            quiet("Draft review")
                .on_press(Msg::DraftReview(app.current_id.clone(), i))
                .el(),
        );
    }
    parts.push(Flex::new(Axis::Horizontal, actions).gap(S2).el());
    Flex::new(Axis::Vertical, parts).gap(S3).el().fill_width()
}

fn review_editor(draft: &str, copied: bool) -> Element<Msg> {
    // A standalone multiline editor has no submit action, including Enter.
    let editor = text_input(draft)
        .multiline(8)
        .text_size(SIZE_M)
        .on_input(Msg::EditReview)
        .el()
        .fill_width()
        .key("review");
    let panel = col![
        region_label("Review draft · unsent"),
        editor,
        note(
            "Remove private details. In Agents, choose a recipient and paste into an empty message."
        ),
        row![
            quiet("Discard draft").on_press(Msg::DiscardReview).el(),
            spacer(),
            outlined(if copied { "Copied" } else { "Copy brief" })
                .access_name("Copy brief")
                .on_press_if(
                    !draft.trim().is_empty(),
                    Msg::Copy(draft.to_string(), REVIEW_COPY)
                )
                .el()
        ]
        .fill_width()
    ]
    .gap(S2)
    .padding(Insets::new(S2, S6, S5, S6));
    container(container(panel).max_width(COLUMN_W))
        .align(Align::Center, Align::Start)
        .el()
        .fill_width()
}

fn composer(app: &ConsApp) -> Element<Msg> {
    let busy = app.busy();
    let mut rows: Vec<Element<Msg>> = Vec::new();
    if app.show_context {
        rows.push(activity::context_panel(app));
    }
    if !app.attachments.is_empty() {
        let chips = app
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let remove = crate::widgets::button::btn("", crate::widgets::button::Rank::Quiet)
                    .lead(Glyph::Close)
                    .on_press(Msg::Unattach(i))
                    .access_name(format!("Remove {}", a.name));
                container(
                    row![
                        gap(S3),
                        container(crate::widgets::caption(&a.name)).max_width(208.0),
                        remove.el()
                    ]
                    .gap(S1),
                )
                .background(FIELD)
                .radius(RADIUS)
                .el()
            })
            .collect();
        let chips = Flex::new(Axis::Horizontal, chips)
            .gap(S2)
            .wrap()
            .el()
            .fill_width();
        rows.push(if app.attachments.len() > 2 || app.show_context {
            // Leave the message and Send reachable even with twelve files.
            container(scroll(chips))
                .max_height(if app.show_context {
                    CONTROL
                } else {
                    CONTROL * 2.0 + S2
                })
                .el()
                .fill_width()
        } else {
            chips
        });
    }
    // The provider's own default has no name to address.
    let placeholder = match app.model() {
        _ if app.is_local() && app.attachments.is_empty() && !app.entries.is_empty() && !busy => {
            "Message · /context for details · Shift+Enter for a new line".into()
        }
        _ if app.is_local() => "Message · Enter to send · Shift+Enter for a new line".into(),
        Some(m) => format!("Message {}", m.name),
        None if app.status.model.is_empty() || app.status.model == "default" => "Message".into(),
        None => format!("Message {}", app.model_label()),
    };
    let blocked = app.local_issue().is_some();
    let can_send = !busy
        && (!blocked || app.local_command().is_some())
        && (!app.draft.trim().is_empty() || !app.attachments.is_empty());
    let input = chat_input(&app.draft, &placeholder, Msg::Draft, Some(Msg::Send))
        .focus_now(
            app.focus_composer && app.menu.is_none(),
            Msg::ComposerFocused,
        )
        .live(app.stream.is_some(), app.motion)
        .el()
        // Loading or refreshing the catalog can add rows above the editor.
        // Keep its focus, selection and undo history with this chat.
        .key(("draft", &app.current_id));
    let refocus = |k: MenuKind| app.refocus == Some(k);
    let mut route: Vec<Element<Msg>> = Vec::new();
    let name = app.provider().map(ConsApp::route_name).unwrap_or_else(|| {
        if app.status.provider.is_empty() {
            "Route".into()
        } else {
            app.status.provider.clone()
        }
    });
    route.push(
        picker(name, |r| Msg::OpenMenu(MenuKind::Provider, r))
            .enabled(!busy && !app.providers.is_empty())
            .focus_now(refocus(MenuKind::Provider), Msg::Refocused)
            .access_name("Route")
            .el(),
    );
    if app.is_local() {
        route.push(
            picker(app.engine().label(), |r| Msg::OpenMenu(MenuKind::Engine, r))
                .enabled(!busy)
                .access_name("Inference engine")
                .focus_now(refocus(MenuKind::Engine), Msg::Refocused)
                .el(),
        );
    }
    let model_ready = matches!(app.models, Load::Ready(_) | Load::Wrong(_));
    let model_label = if matches!(app.models, Load::Waiting) && app.status.model.is_empty() {
        "Loading models".to_string()
    } else if app.is_local() {
        app.model()
            .map(catalog::composer_label)
            .unwrap_or_else(|| app.model_label())
    } else {
        app.model_label()
    };
    let model = picker(model_label, |r| Msg::OpenMenu(MenuKind::Model, r))
        .enabled(!busy && model_ready)
        .focus_now(refocus(MenuKind::Model), Msg::Refocused)
        .access_name("Model")
        .el();
    // Leave room for Effort before measuring a long filename or endpoint.
    route.push(if app.is_local() {
        model.fill_width()
    } else {
        model
    });
    if let Some(effort) = app.effort_label() {
        route.push(
            picker(effort, |r| Msg::OpenMenu(MenuKind::Effort, r))
                .enabled(!busy)
                .focus_now(refocus(MenuKind::Effort), Msg::Refocused)
                .access_name("Effort")
                .el(),
        );
    }
    if app.is_local() {
        route.push(
            quiet("Settings")
                .disclosure(app.local.settings)
                .on_press(Msg::Local(LocalMsg::Settings))
                .el(),
        );
    }
    let route = Flex::new(Axis::Horizontal, route)
        .gap(S2)
        .align(Align::Center)
        .el();
    let mut controls = Vec::new();
    if app.is_local() {
        rows.push(route.fill_width());
        if app.local.settings {
            rows.push(local::settings(app));
        }
        if let Some(reason) = app.local_issue() {
            rows.push(txt(reason, SIZE_S, Weight::Medium, ATTENTION).into());
        }
    } else {
        controls.push(route);
    }
    rows.push(input);
    if app.is_local() {
        let access = app.local.access.settings();
        let mode = access.mode;
        let label = if mode.host() {
            format!("⚠  {}", mode.label())
        } else if !app.supports_tools() {
            "Chat only".to_owned()
        } else if app.tools && access.network && mode != crate::backend::AccessMode::Inspect {
            format!("{} · Network", mode.label())
        } else {
            mode.label().to_owned()
        };
        controls.push(
            picker(label, |r| Msg::OpenMenu(MenuKind::Access, r))
                .enabled(!busy && (app.supports_tools() || app.tools))
                .access_name("Computer access")
                .focus_now(refocus(MenuKind::Access), Msg::Refocused)
                .el(),
        );
    } else if app.supports_tools() {
        controls.push(
            toggle::switch(
                "Tools",
                app.tools,
                (!busy).then_some(Msg::Tools(!app.tools)),
            )
            .el(),
        );
    }
    controls.push(activity::context_button(app));
    let action = if let Some(s) = &app.stream {
        outlined(if s.can_stop() { "Stop" } else { s.label() })
            .on_press_if(s.can_stop(), Msg::Stop(s.request_id.clone()))
            .el()
    } else {
        filled(app.local_command().unwrap_or("Send"))
            .on_press_if(can_send, Msg::Send)
            .el()
    };
    let attach = quiet("Attach")
        .lead(Glyph::Clip)
        .on_press_if(!busy, Msg::Attach)
        .access_name("Attach files")
        .el();
    rows.push(
        row![
            Flex::new(Axis::Horizontal, controls)
                .gap(S3)
                .wrap()
                .align(Align::Center)
                .el()
                .fill_width(),
            attach,
            action
        ]
        .gap(S2)
        .align(Align::End)
        .fill_width(),
    );
    let col = Flex::new(Axis::Vertical, rows)
        .gap(S2)
        .padding(Insets::new(S3, S5, S4, S5))
        .el()
        .fill_width();
    // Centre in one pass. Stretching a narrow container to the window
    // remeasures the input with only its first measured height left.
    row![
        spacer(),
        container(col)
            .max_width(COLUMN_W)
            .background(GROUND.with_alpha(0.95))
            .radius(S3),
        spacer()
    ]
    .fill_width()
}
