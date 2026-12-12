//! Chat: the saved chats in the index column at the left, the conversation
//! and the message box beside it. An empty chat shows the field's iris with
//! the name under it and two notes on what a message would go to.

use super::parts::*;
use crate::app::{ConsApp, Entry, INTERRUPTED, Load, MenuKind, Msg};
use crate::tokens::*;
use crate::util;
use crate::widgets::beacon::Phase;
use crate::widgets::button::{filled, outlined, picker, quiet};
use crate::widgets::composer::chat_input;
use crate::widgets::dock::Standing;
use crate::widgets::field_view::{AgentMark, StageNote, backing, iris_notes, iris_title};
use crate::widgets::follow::follow;
use crate::widgets::rows::session_row;
use crate::widgets::{Glyph, toggle};
use wisp::prelude::*;

pub fn body(app: &ConsApp) -> Element<Msg> {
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
                            util::rel_time(m.updated_ms),
                            m.id == app.current_id,
                            Msg::Open(m.id.clone()),
                            (!app.busy()).then(|| Msg::Delete(m.id.clone())),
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
                    format!("Deleted “{}”.", d.session.title),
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
            follow(transcript(app), app.follow_serial).el().fill()
        ]
        .fill()
    };
    let content = col![upper.fill(), composer(app)].fill();
    let mut layers = Vec::new();
    if empty {
        layers.push(iris_notes(app.field.clone(), stage_note(app), agent_marks(app)).el());
    } else {
        layers.push(backing(app.field.clone(), COLUMN_W + S10 * 2.0).el());
    }
    layers.push(content);
    DropTarget::new(Stack::new(layers).el().fill())
        .on_drop(Msg::Dropped)
        .el()
        .fill()
}

/// The conversation's head: the route, what it is doing in words, and the
/// model, beside the cluster small.
fn chat_station(app: &ConsApp) -> Element<Msg> {
    let title = app
        .provider()
        .map(ConsApp::route_name)
        .unwrap_or_else(|| app.status.provider.clone());
    let (phase, state) = match &app.stream {
        Some(s) if s.stopping => (Phase::Working, Some(("Stopping", INK_2))),
        Some(s) if s.text.is_empty() => (Phase::Working, Some(("Thinking", CORONA))),
        Some(_) => (Phase::Working, Some(("Answering", CORONA))),
        None => (Phase::Rest, None),
    };
    station(phase, app.motion, 40.0, &title, state, &app.model_label())
}

/// What a message would go to, for the stage: the route, its model, and
/// what the program knows of it. The local agent says whether its engine
/// is running and how many models it has.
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
    let model = app
        .model()
        .map(|m| m.name.clone())
        .unwrap_or_else(|| app.model_label());
    let mut facts: Vec<(String, String)> = Vec::new();
    let mut fact = |k: &str, v: String| facts.push((k.to_string(), v));
    if local {
        if let Load::Ready(models) = &app.models {
            // A running engine's models are "<address>#<model>"; files on
            // disk are "file:<path>".
            let running = models.iter().filter(|m| m.id.contains('#')).count();
            let files = models.iter().filter(|m| m.id.starts_with("file:")).count();
            fact(
                "Engine",
                match (running, files) {
                    (0, 0) => "No model found".into(),
                    (0, _) => "Starts on send".into(),
                    _ => "Running".into(),
                },
            );
            fact("Models", format!("{} available", running + files));
        }
    } else if let Some(p) = app.provider().filter(|p| !p.vendor.is_empty()) {
        fact("Runs at", p.vendor.clone());
    }
    if let Some(n) = app.model().and_then(|m| m.context_window) {
        fact("Context", format!("{} tokens", tokens_short(n)));
    }
    if let Some(e) = app.effort_label() {
        fact("Effort", e);
    }
    if app.provider().is_some_and(|p| p.supports_agent) {
        fact("Tools", if app.tools { "On" } else { "Off" }.into());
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
            Entry::Assistant { content, thinking } => {
                assistant(app, i, content, thinking.as_deref())
            }
            Entry::Wrong {
                title,
                detail,
                retry,
            } => wrong(
                title,
                detail,
                (*retry && i + 1 == app.entries.len() && !app.busy()).then_some(Msg::Retry),
            ),
            Entry::Note(t) => note(t),
        });
    }
    if let Some(s) = &app.stream {
        let mut parts: Vec<Element<Msg>> = Vec::new();
        // The station at the head says Thinking, Answering or Stopping.
        if s.text.is_empty() {
            if let Some(last) = s.thinking.lines().rev().find(|l| !l.trim().is_empty()) {
                // Labelled like YOU, so thought never reads as a note.
                let line: String = last.trim().chars().take(140).collect();
                parts.push(region_label("Reasoning").into());
                parts.push(barred(
                    txt(line, SIZE_S, Weight::Regular, INK_2).into(),
                    LINE,
                ));
            }
        } else {
            parts.extend(blocks(&s.text, u64::MAX - 1000, None));
        }
        items.push(Flex::new(Axis::Vertical, parts).gap(S3).el().fill_width());
    }
    column_of(items, Insets::new(S8, S6, S8, S6))
}

fn assistant(app: &ConsApp, i: usize, content: &str, thinking: Option<&str>) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(t) = thinking.filter(|t| !t.trim().is_empty()) {
        let open = app.open_reasoning.contains(&i);
        let toggle = quiet("Reasoning")
            .lead(if open {
                Glyph::ChevronDown
            } else {
                Glyph::ChevronRight
            })
            .on_press(Msg::ToggleReasoning(i))
            .access_name(if open {
                "Hide reasoning"
            } else {
                "Show reasoning"
            });
        parts.push(row![toggle.el()].into());
        if open {
            parts.push(barred(
                txt(t.trim(), SIZE_S, Weight::Regular, INK_2)
                    .line_height(LEADING)
                    .into(),
                LINE,
            ));
        }
    }
    let (answer, stopped) = match content.rfind(INTERRUPTED) {
        Some(at) => (&content[..at], Some(&content[at + INTERRUPTED.len()..])),
        None => (content, None),
    };
    let key = (i as u64 + 1) << 16;
    parts.extend(blocks(answer, key, app.copied));
    if let Some(why) = stopped {
        parts.push(
            // Said in words, in the second ink: amber is kept for what
            // waits for you.
            barred(
                txt(
                    format!("Stopped before the end: {}", why.trim()),
                    SIZE_S,
                    Weight::Medium,
                    INK_2,
                )
                .into(),
                EDGE,
            ),
        );
    }
    // Copying is a small mark at the reply's foot; it says so once done.
    let copy = if app.copied == Some(key) {
        "Copied"
    } else {
        ""
    };
    parts.push(
        row![
            quiet(copy)
                .lead(Glyph::Copy)
                .on_press(Msg::Copy(answer.trim().to_string(), key))
                .access_name("Copy answer")
                .el()
        ]
        .into(),
    );
    Flex::new(Axis::Vertical, parts).gap(S3).el().fill_width()
}

fn composer(app: &ConsApp) -> Element<Msg> {
    let busy = app.busy();
    let mut rows: Vec<Element<Msg>> = Vec::new();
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
                        txt(a.name.clone(), SIZE_XS, Weight::Medium, INK),
                        remove.el()
                    ]
                    .gap(S1),
                )
                .background(FIELD)
                .radius(RADIUS)
                .el()
            })
            .collect();
        rows.push(
            Flex::new(Axis::Horizontal, chips)
                .gap(S2)
                .wrap()
                .el()
                .fill_width(),
        );
    }
    // The provider's own default has no name to address.
    let placeholder = match app.model() {
        Some(m) => format!("Message {}", m.name),
        None if app.status.model.is_empty() || app.status.model == "default" => "Message".into(),
        None => format!("Message {}", app.model_label()),
    };
    let can_send = !busy && (!app.draft.trim().is_empty() || !app.attachments.is_empty());
    rows.push(
        chat_input(&app.draft, &placeholder, Msg::Draft, Some(Msg::Send))
            .focus_now(
                app.focus_composer && app.menu.is_none(),
                Msg::ComposerFocused,
            )
            .live(app.stream.is_some(), app.motion)
            .el(),
    );

    let refocus = |k: MenuKind| app.refocus == Some(k);
    // Where the message goes (provider, model, effort) reads as one thing:
    // the route, in one outline.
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
    let model_ready = matches!(app.models, Load::Ready(_) | Load::Wrong(_));
    let model_label = if matches!(app.models, Load::Waiting) && app.status.model.is_empty() {
        "Loading models".to_string()
    } else {
        app.model_label()
    };
    route.push(
        picker(model_label, |r| Msg::OpenMenu(MenuKind::Model, r))
            .enabled(!busy && model_ready)
            .focus_now(refocus(MenuKind::Model), Msg::Refocused)
            .access_name("Model")
            .el(),
    );
    if let Some(effort) = app.effort_label() {
        route.push(
            picker(effort, |r| Msg::OpenMenu(MenuKind::Effort, r))
                .enabled(!busy)
                .focus_now(refocus(MenuKind::Effort), Msg::Refocused)
                .access_name("Effort")
                .el(),
        );
    }
    // The route's pickers stand in a row, parted by short hairlines.
    let mut parted: Vec<Element<Msg>> = Vec::new();
    for (i, p) in route.into_iter().enumerate() {
        if i > 0 {
            parted.push(
                container(Divider::new(Axis::Vertical).color(LINE))
                    .el()
                    .height(Length::Px(S4)),
            );
        }
        parted.push(p);
    }
    let mut controls: Vec<Element<Msg>> = vec![
        Flex::new(Axis::Horizontal, parted)
            .gap(S1)
            .align(Align::Center)
            .el(),
    ];
    if app.provider().is_some_and(|p| p.supports_agent) {
        controls.push(
            toggle::switch(
                "Tools",
                app.tools,
                (!busy).then_some(Msg::Tools(!app.tools)),
            )
            .el(),
        );
    }
    let action = if let Some(s) = &app.stream {
        outlined(if s.stopping { "Stopping" } else { "Stop" })
            .on_press_if(!s.stopping, Msg::Stop)
            .el()
    } else {
        filled("Send").on_press_if(can_send, Msg::Send).el()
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
        .padding(Insets::new(S2, S6, S5, S6))
        .el()
        .fill_width();
    container(container(col).max_width(COLUMN_W))
        .align(Align::Center, Align::Start)
        .el()
        .fill_width()
}
