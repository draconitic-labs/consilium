//! What the window shows, built from the app's state. The particle field
//! fills the window; over it, a top bar with the name, the two places and
//! what is live right now, then the current place: an index column at the
//! left and the object (the conversation, or an agent's feed) beside it.
//! The Agents place adds the agent selector along the bottom.

mod activity;
pub mod agents;
pub(crate) mod catalog;
pub mod chat;
mod local;
pub mod parts;

use crate::app::{ConsApp, Load, MenuKind, Msg, Place};
use crate::tokens::*;
use crate::widgets::dock::Standing;
use crate::widgets::faces::faces;
use crate::widgets::field_view::field_view;
use crate::widgets::menu::{MenuItem, menu};
use crate::widgets::overlay::{Anchor, layer};
use crate::widgets::pill::pill;
use crate::widgets::tabs::place_tab;
use wisp::prelude::*;

pub fn root(app: &ConsApp) -> Element<Msg> {
    let body = match app.place {
        Place::Chat => chat::body(app),
        Place::Agents => agents::body(app),
    };
    let page = col![top_bar(app), body.fill()].fill();
    let mut layers = vec![field_view(app.field.clone(), page).el()];
    if let Some(m) = overlay(app) {
        layers.push(m);
    }
    faces(Stack::new(layers).el().fill()).el()
}

fn top_bar(app: &ConsApp) -> Element<Msg> {
    let running = app.running_agents();
    let places = row![
        place_tab("Chat", app.place == Place::Chat, Msg::Place(Place::Chat))
            .arrows(None, Some(Msg::Place(Place::Agents)))
            .el(),
        place_tab(
            "Agents",
            app.place == Place::Agents,
            Msg::Place(Place::Agents)
        )
        .count((running > 0).then_some(running))
        .arrows(Some(Msg::Place(Place::Chat)), None)
        .el(),
    ]
    .gap(S2);
    // What is live right now, each with words; nothing when nothing is.
    let mut live: Vec<Element<Msg>> = Vec::new();
    if let Some(label) = app.activity_label() {
        let lit = !app.stream.as_ref().is_some_and(|s| s.cancel.is_cancelled());
        live.push(pill(label, CORONA, lit).el());
    }
    if let Load::Ready(list) = &app.agents {
        let waiting: Vec<_> = list
            .iter()
            .filter(|a| Standing::of(&a.status) == Standing::Waiting)
            .collect();
        let working = list
            .iter()
            .filter(|a| Standing::of(&a.status) == Standing::Working)
            .count();
        if let Some(first) = waiting.first() {
            let words = if waiting.len() == 1 {
                "1 agent waiting for you".to_string()
            } else {
                format!("{} agents waiting for you", waiting.len())
            };
            live.push(
                pill(words, ATTENTION, true)
                    .on_press(Msg::OpenAgent(first.id.clone()))
                    .el(),
            );
        }
        if working > 0 {
            let words = if working == 1 {
                "1 agent working".to_string()
            } else {
                format!("{working} agents working")
            };
            live.push(
                pill(words, CORONA, true)
                    .on_press(Msg::Place(Place::Agents))
                    .el(),
            );
        }
    }
    row![
        gap(S4),
        crate::widgets::button::quiet(if app.sidebar {
            "Hide chats"
        } else {
            "Show chats"
        })
        .on_press_if(app.place == Place::Chat, Msg::ToggleSidebar)
        .el(),
        gap(S3),
        Text::new("CONSILIUM")
            .family(DISPLAY)
            .size(SIZE_LABEL + 2.0)
            .color(INK),
        gap(S8),
        places,
        spacer(),
        Flex::new(Axis::Horizontal, live)
            .gap(S2)
            .align(Align::Center),
        gap(S6),
    ]
    .align(Align::Center)
    .height(Length::Px(TOPBAR_H))
    .fill_width()
}

fn overlay(app: &ConsApp) -> Option<Element<Msg>> {
    let (kind, rect, serial) = app.menu?;
    let (name, items): (&str, Vec<MenuItem<Msg>>) = match kind {
        MenuKind::Provider => (
            "Provider",
            app.offered()
                .into_iter()
                .map(|p| {
                    MenuItem::item(
                        ConsApp::route_name(p),
                        None,
                        p.id == app.status.provider,
                        Msg::PickProvider(p.id.clone()),
                    )
                })
                .collect(),
        ),
        MenuKind::Engine => ("Inference engine", local::engines(app)),
        MenuKind::Temperature | MenuKind::TopP | MenuKind::TopK | MenuKind::Placement => {
            local::tuning(app, kind)
        }
        MenuKind::Access => ("Computer access", local::permissions(app)),
        MenuKind::Local(field) => (field.title(), catalog::items(app, field)),
        MenuKind::Model => (
            "Model",
            match &app.models {
                Load::Waiting => vec![MenuItem::note("Loading models")],
                Load::Wrong(e) => vec![
                    MenuItem::note("The models could not be listed."),
                    MenuItem::note(e.lines().next().unwrap_or("").to_string()),
                ],
                Load::Ready(ms) if ms.is_empty() => {
                    vec![MenuItem::note("No models to choose from.")]
                }
                Load::Ready(_) if app.is_local() => {
                    let mut items = Vec::new();
                    items.push(
                        MenuItem::note(if app.local.query.is_empty() {
                            let (ready, all) = catalog::counts(app);
                            if all == 0 {
                                "Type to filter models".to_owned()
                            } else {
                                format!("Type to filter models  ·  {ready} of {all} ready")
                            }
                        } else {
                            format!("Search  ·  {}", app.local.query)
                        })
                        .with_key(format!("filter:{}", app.local.query)),
                    );
                    items.extend(catalog::items(app, catalog::Field::Model));
                    items
                }
                Load::Ready(ms) => ms
                    .iter()
                    .map(|m| {
                        MenuItem::item(
                            m.name.clone(),
                            Some(activity::catalog_window(app, m)),
                            m.id == app.status.model,
                            Msg::PickModel(m.id.clone()),
                        )
                        .with_key(m.id.clone())
                    })
                    .collect(),
            },
        ),
        MenuKind::Effort => {
            let cur = if app.status.effort.is_empty() {
                "default"
            } else {
                app.status.effort.as_str()
            };
            (
                "Effort",
                app.model()
                    .map(|m| {
                        m.efforts
                            .iter()
                            .map(|e| {
                                MenuItem::item(
                                    e.label.clone(),
                                    (app.is_local() && !e.description.is_empty())
                                        .then(|| e.description.clone()),
                                    e.id == cur
                                        || (app.is_local() && cur == "default" && e.default),
                                    Msg::PickEffort(e.id.clone()),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            )
        }
        MenuKind::Route => (
            "Send by",
            app.agent_routes()
                .into_iter()
                .map(|(id, label)| {
                    MenuItem::item(
                        label,
                        None,
                        id == app.agent_route,
                        Msg::PickRoute(id.to_string()),
                    )
                })
                .collect(),
        ),
    };
    let m = menu(name, items, serial, Msg::CloseMenu).min_width(rect.w.max(180.0));
    let m = if app.is_local()
        && matches!(
            kind,
            MenuKind::Model
                | MenuKind::Local(_)
                | MenuKind::Effort
                | MenuKind::Access
                | MenuKind::Engine
                | MenuKind::Placement
        ) {
        m.local_models()
    } else {
        m
    };
    let m = if app.is_local() && kind == MenuKind::Model {
        m.search(app.local.query.clone(), |q| {
            Msg::Local(crate::app::LocalMsg::Filter(q))
        })
    } else {
        m
    };
    Some(layer(m.el(), Anchor::At { rect, above: true }, Msg::CloseMenu).el())
}
