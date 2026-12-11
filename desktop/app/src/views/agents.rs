//! Agents: the Claude Code and Codex sessions running on this computer. The
//! selector runs along the bottom, one tab for each
//! agent. The index column at the left describes the chosen agent and, at
//! its foot, starts new ones; beside it, the chosen agent's live feed or
//! terminal, its keys and a box to message it.

use super::parts::*;
use crate::app::{AgentTab, ConsApp, Load, MenuKind, Msg};
use crate::backend::{AgentInfo, FeedEvent};
use crate::tokens::*;
use crate::util;
use crate::widgets::Glyph;
use crate::widgets::beacon::Phase;
use crate::widgets::button::{Rank, btn, filled, picker, quiet};
use crate::widgets::composer::chat_input;
use crate::widgets::dock::{Standing, agent_tab, dock_row};
use crate::widgets::field_view::{StageNote, backing, iris_notes, iris_title};
use crate::widgets::follow::follow;
use crate::widgets::tabs::place_tab;
use wisp::prelude::*;

/// An agent's name as the program reports it is often its first prompt:
/// drop a Markdown heading mark and write the home folder as ~.
fn display_name(name: &str) -> String {
    let name = name.trim_start_matches('#').trim();
    crate::util::short_path(name)
}

fn kind_label(kind: &str) -> &'static str {
    if kind == "codex" {
        "Codex"
    } else {
        "Claude Code"
    }
}

/// Parents first, each followed by its subagents.
fn ordered(list: &[AgentInfo]) -> Vec<(&AgentInfo, u8)> {
    let mut out = Vec::new();
    let is_child = |a: &AgentInfo| {
        a.parent_id
            .as_ref()
            .is_some_and(|p| list.iter().any(|x| &x.id == p))
    };
    for a in list.iter().filter(|a| !is_child(a)) {
        out.push((a, 0));
        for c in list
            .iter()
            .filter(|c| c.parent_id.as_deref() == Some(a.id.as_str()))
        {
            out.push((c, 1));
        }
    }
    out
}

pub fn body(app: &ConsApp) -> Element<Msg> {
    col![
        row![
            index_column(app.field.clone(), dossier(app)),
            main(app).fill()
        ]
        .align(Align::Stretch)
        .fill(),
        dock(app),
    ]
    .fill()
}

/// The chosen agent, described; at the foot, starting a new one.
fn dossier(app: &ConsApp) -> Element<Msg> {
    let mut top: Vec<Element<Msg>> = Vec::new();
    match app.selected_agent() {
        Some(a) => {
            top.push(region_label("Agent").into());
            top.push(
                txt(display_name(&a.name), SIZE_L, Weight::SemiBold, INK)
                    .line_height(1.3)
                    .into(),
            );
            let standing = Standing::of(&a.status);
            let mut facts = vec![
                fact(
                    "Program",
                    mono_txt(kind_label(&a.kind), SIZE_XS, INK).into(),
                ),
                fact(
                    "Folder",
                    mono_txt(tail_path(&util::short_path(&a.cwd), 20), SIZE_XS, INK)
                        .no_wrap()
                        .into(),
                ),
            ];
            if let Some(m) = &a.model {
                facts.push(fact("Model", mono_txt(m.clone(), SIZE_XS, INK).into()));
            }
            facts.push(fact(
                "State",
                txt(
                    standing.words(),
                    SIZE_S,
                    Weight::Medium,
                    if standing == Standing::Waiting {
                        ATTENTION
                    } else {
                        INK_2
                    },
                )
                .into(),
            ));
            if let Some(t) = a.started_ms {
                facts.push(fact(
                    "Started",
                    mono_txt(format!("{} ago", util::rel_time(t)), SIZE_XS, INK)
                        .no_wrap()
                        .into(),
                ));
            }
            top.push(gap(S1));
            top.push(Flex::new(Axis::Vertical, facts).gap(0.0).el().fill_width());
        }
        None => {
            top.push(region_label("Agent").into());
            let words = match &app.agents {
                Load::Ready(list) if list.is_empty() => "No agents are running.",
                Load::Ready(_) => "None picked.",
                Load::Waiting => "Looking for agents",
                Load::Wrong(_) => "Agents could not be listed.",
            };
            top.push(txt(words, SIZE_S, Weight::Regular, INK_2).into());
        }
    }
    let folder = text_input(app.launch_dir.clone())
        .placeholder("Folder")
        .on_input(Msg::LaunchDir)
        .el()
        .fill_width();
    let launch = Flex::new(
        Axis::Horizontal,
        vec![
            quiet("Claude Code")
                .lead(Glyph::Plus)
                .on_press(Msg::Launch("claude"))
                .access_name("Start Claude Code")
                .el(),
            quiet("Codex")
                .lead(Glyph::Plus)
                .on_press(Msg::Launch("codex"))
                .access_name("Start Codex")
                .el(),
        ],
    )
    .gap(S2)
    .wrap()
    .el()
    .fill_width();
    let mut foot: Vec<Element<Msg>> = vec![
        Divider::new(Axis::Horizontal).color(RULE).into(),
        gap(S1),
        region_label("Start an agent in").into(),
        folder,
        launch,
    ];
    if app.agent.is_none() {
        if let Some((text, bad)) = &app.agent_notice {
            foot.push(
                txt(
                    text.clone(),
                    SIZE_XS,
                    Weight::Regular,
                    if *bad { WRONG } else { INK_2 },
                )
                .into(),
            );
        }
    }
    col![
        Flex::new(Axis::Vertical, top).gap(S2).el().fill_width(),
        spacer(),
        Flex::new(Axis::Vertical, foot).gap(S2).el().fill_width(),
    ]
    .padding(Insets::new(S5, S4, S4, S4))
    .fill()
}

const FACT_LABEL_W: f32 = 96.0;

/// A path short enough for the description: its last folders, after an
/// ellipsis when the front is cut.
fn tail_path(path: &str, max: usize) -> String {
    let n = path.chars().count();
    if n <= max {
        return path.to_string();
    }
    let tail: String = path.chars().skip(n - (max - 1)).collect();
    // Cut at a folder boundary when there is one.
    match tail.find('/') {
        Some(i) if i + 1 < tail.len() => format!("…{}", &tail[i..]),
        _ => format!("…{tail}"),
    }
}

/// One line of the description: a capital label and its value, under a rule.
fn fact(label: &str, value: Element<Msg>) -> Element<Msg> {
    col![
        Divider::new(Axis::Horizontal).color(RULE),
        row![
            container(region_label(label))
                .el()
                .width(Length::Px(FACT_LABEL_W)),
            value
        ]
        .align(Align::Center)
        .padding(Insets::new(S2, 0.0, S2, 0.0))
        .fill_width()
    ]
    .fill_width()
}

/// The selector along the bottom: a tab for each agent, subagents after
/// their parent. Tabs that do not fit wrap onto another row.
fn dock(app: &ConsApp) -> Element<Msg> {
    let content: Element<Msg> = match &app.agents {
        Load::Waiting => txt("Looking for agents", SIZE_S, Weight::Regular, INK_2).into(),
        Load::Wrong(e) => row![
            txt("Agents could not be listed.", SIZE_S, Weight::SemiBold, INK),
            mono_txt(e.lines().next().unwrap_or("").trim(), SIZE_XS, INK_2).no_wrap()
        ]
        .gap(S3)
        .align(Align::Center)
        .into(),
        Load::Ready(list) if list.is_empty() => txt(
            "No agents are running. Start one from the left.",
            SIZE_S,
            Weight::Regular,
            INK_2,
        )
        .into(),
        Load::Ready(list) => {
            let tabs = ordered(list)
                .into_iter()
                .enumerate()
                .map(|(i, (a, depth))| {
                    let when = a
                        .updated_ms
                        .or(a.started_ms)
                        .map(util::rel_time)
                        .unwrap_or_default();
                    agent_tab(
                        display_name(&a.name),
                        Standing::of(&a.status),
                        when,
                        i + 1,
                        app.agent.as_deref() == Some(a.id.as_str()),
                        depth > 0,
                        Msg::SelectAgent(a.id.clone()),
                    )
                    .el()
                    .key(a.id.clone())
                })
                .collect();
            dock_row(tabs, DOCK_H - S3).el().fill_width()
        }
    };
    container(col![
        Divider::new(Axis::Horizontal).color(RULE),
        container(content)
            .padding(Insets::new(S1 + 2.0, S3, S1 + 2.0, S3))
            .align(Align::Start, Align::Center)
            .el()
            .fill_width()
    ])
    .background(GROUND.with_alpha(0.8))
    .el()
    .fill_width()
}

pub fn main(app: &ConsApp) -> Element<Msg> {
    let content: Element<Msg> = match (app.agent.as_ref(), app.selected_agent()) {
        (None, _) => {
            // The overview: the iris, and beside it how the agents stand,
            // each on its orbit.
            let marks = super::chat::agent_marks(app);
            let count = |s: Standing| marks.iter().filter(|m| m.standing == s).count();
            let finished = match &app.agents {
                Load::Ready(list) => list.iter().filter(|a| a.status == "done").count(),
                _ => 0,
            };
            let note = StageNote {
                title: "This computer".into(),
                model: "Pick an agent below to follow it".into(),
                facts: [
                    ("Waiting", Standing::Waiting),
                    ("Working", Standing::Working),
                    ("Idle", Standing::Idle),
                ]
                .into_iter()
                .map(|(k, s)| (k.to_string(), count(s).to_string()))
                .chain(std::iter::once((
                    "Finished".to_string(),
                    finished.to_string(),
                )))
                .collect(),
            };
            let notes = iris_notes(app.field.clone(), Some(note), marks).el();
            let anchor = col![spacer(), iris_title(app.field.clone()).el(), gap(S6)].fill();
            return Stack::new(vec![notes, anchor]).el().fill();
        }
        (Some(_), None) if matches!(app.agents, Load::Ready(_)) => col![
            spacer(),
            container(txt(
                "This agent has stopped.",
                SIZE_M,
                Weight::Regular,
                INK_2
            ))
            .align(Align::Center, Align::Start)
            .el()
            .fill_width(),
            spacer()
        ]
        .fill(),
        (Some(_), None) => col![spacer()].fill(),
        (Some(_), Some(a)) => pane(app, a),
    };
    let layers = vec![
        backing(app.field.clone(), COLUMN_W + S10 * 2.0).el(),
        content,
    ];
    Stack::new(layers).el().fill()
}

fn pane(app: &ConsApp, a: &AgentInfo) -> Element<Msg> {
    let mut tabs = vec![
        place_tab(
            "Activity",
            app.agent_tab == AgentTab::Activity,
            Msg::AgentTab(AgentTab::Activity),
        )
        .el(),
    ];
    if a.terminal.is_some() {
        tabs.push(
            place_tab(
                "Terminal",
                app.agent_tab == AgentTab::Terminal,
                Msg::AgentTab(AgentTab::Terminal),
            )
            .el(),
        );
    }
    // The agent's state, in words beside the cluster small, at the
    // right of the tabs.
    let standing = Standing::of(&a.status);
    let (phase, ink) = match standing {
        Standing::Working => (Phase::Working, CORONA),
        Standing::Waiting => (Phase::Waiting, ATTENTION),
        _ => (Phase::Rest, INK_2),
    };
    tabs.push(spacer());
    tabs.push(station(
        phase,
        app.motion,
        32.0,
        "",
        Some((standing.words(), ink)),
        &a.model.clone().unwrap_or_default(),
    ));
    let top = col![
        Flex::new(Axis::Horizontal, tabs)
            .gap(S2)
            .align(Align::Center),
        Divider::new(Axis::Horizontal).color(RULE)
    ]
    .gap(S1)
    .padding(Insets::new(S3, S6, 0.0, S6));

    let body: Element<Msg> = match app.agent_tab {
        AgentTab::Activity => match &app.feed {
            Load::Waiting => column_of(
                vec![note("Reading the transcript")],
                Insets::new(S5, S6, S5, S6),
            ),
            Load::Wrong(e) => column_of(
                vec![wrong("The transcript could not be read.", e, None)],
                Insets::new(S5, S6, S5, S6),
            ),
            Load::Ready(ev) if ev.is_empty() => column_of(
                vec![note("Nothing in the transcript yet.")],
                Insets::new(S5, S6, S5, S6),
            ),
            Load::Ready(ev) => column_of(
                ev.iter()
                    .enumerate()
                    // A tool that returned only an image has no text to show.
                    .filter(|(_, e)| {
                        !(e.kind == "tool_result" && !e.error && e.text.trim().is_empty())
                    })
                    .map(|(i, e)| feed_event(app, i, e))
                    .collect(),
                Insets::new(S5, S6, S6, S6),
            ),
        },
        AgentTab::Terminal => match &app.screen {
            Load::Waiting => column_of(
                vec![note("Reading the terminal")],
                Insets::new(S5, S6, S5, S6),
            ),
            Load::Wrong(e) => column_of(
                vec![wrong("The terminal could not be read.", e, None)],
                Insets::new(S5, S6, S5, S6),
            ),
            Load::Ready(s) => column_of(
                // Rows set as close as a terminal's cells, so box-drawing
                // characters join.
                vec![
                    mono_txt(s.trim_end(), SIZE_S, INK)
                        .line_height(1.0)
                        .no_wrap()
                        .into(),
                ],
                Insets::new(S5, S6, S6, S6),
            ),
        },
    };
    let body = container(follow(body, app.follow_serial).el()).el().fill();
    let lower = container(composer(app, a)).max_width(COLUMN_W);
    let lower = container(lower)
        .align(Align::Center, Align::Start)
        .el()
        .fill_width();
    let upper = container(top).max_width(COLUMN_W);
    col![
        container(upper)
            .align(Align::Center, Align::Start)
            .el()
            .fill_width(),
        body,
        lower
    ]
    .fill()
}

fn feed_event(app: &ConsApp, i: usize, e: &FeedEvent) -> Element<Msg> {
    match e.kind.as_str() {
        "user" => user_bubble(&e.text, &[]),
        "assistant" => Flex::new(
            Axis::Vertical,
            blocks(&e.text, (i as u64 + 1) << 20, app.copied),
        )
        .gap(S3)
        .el()
        .fill_width(),
        "thinking" => col![
            region_label("Reasoning"),
            barred(
                txt(e.text.trim(), SIZE_S, Weight::Regular, INK_2)
                    .line_height(LEADING)
                    .into(),
                LINE,
            )
        ]
        .gap(S1)
        .fill_width(),
        "tool" => {
            // Numbered in order, like the tabs' channels, and ruled: the
            // call on its rule, what came back hanging under it.
            let n = match &app.feed {
                Load::Ready(list) => list[..i].iter().filter(|f| f.kind == "tool").count() + 1,
                _ => 1,
            };
            col![
                row![
                    mono_txt(format!("{n:02}"), SIZE_XS, INK_3),
                    region_label(&e.name.clone().unwrap_or_else(|| "Tool".into())).color(INK_2)
                ]
                .gap(S2)
                .align(Align::Center),
                barred(
                    container(mono_txt(e.text.trim(), SIZE_XS, INK))
                        .padding(Insets::new(S1, 0.0, S1, 0.0))
                        .el()
                        .fill_width(),
                    EDGE,
                ),
            ]
            .gap(S1)
            .fill_width()
        }
        "tool_result" => {
            let mut parts = Vec::new();
            if e.error {
                parts.push(Element::from(txt(
                    "Failed",
                    SIZE_XS,
                    Weight::SemiBold,
                    WRONG,
                )));
            }
            // What came back hangs under the call on a rule.
            parts.push(barred(
                container(mono_txt(e.text.trim(), SIZE_XS, INK_2))
                    .padding(Insets::new(S1, 0.0, S1, 0.0))
                    .el()
                    .fill_width(),
                if e.error { WRONG } else { LINE },
            ));
            Flex::new(Axis::Vertical, parts).gap(S1).el().fill_width()
        }
        _ => note(e.text.trim()),
    }
}

const KEYS: [(&str, &str, &str); 8] = [
    ("escape", "Esc", "Escape"),
    ("enter", "Enter", "Enter"),
    ("up", "↑", "Up arrow"),
    ("down", "↓", "Down arrow"),
    ("1", "1", "1"),
    ("2", "2", "2"),
    ("3", "3", "3"),
    ("shift-tab", "⇧Tab", "Shift+Tab"),
];

fn composer(app: &ConsApp, a: &AgentInfo) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = Vec::new();
    // Without Konsole's typing only Codex's Esc works (it interrupts the
    // turn through Codex itself), so the key row shrinks to that.
    if a.can_type || a.codex_thread {
        let keys = KEYS
            .iter()
            .filter(|(k, _, _)| a.can_type || *k == "escape")
            .map(|(k, label, name)| {
                btn(*label, Rank::Outlined)
                    .on_press(Msg::AgentKey(k))
                    .access_name(format!("Press {name}"))
                    .el()
            })
            .collect();
        rows.push(
            Flex::new(Axis::Horizontal, keys)
                .gap(S1)
                .wrap()
                .el()
                .fill_width(),
        );
    }
    if a.terminal.is_some() && !a.can_type && app.agent_tab == AgentTab::Terminal {
        rows.push(txt("Konsole blocks keys from other programs. To allow them: Konsole › Settings › Configure Konsole › General › “Enable the security sensitive parts of the DBus API”, then restart Konsole. That lets every program in your session type into Konsole, so leave it off unless you need it.", SIZE_XS, Weight::Regular, INK_3).into());
    }
    let routes = app.agent_routes();
    if routes.is_empty() {
        rows.push(
            txt(
                "Consilium has no way to send this agent a message.",
                SIZE_S,
                Weight::Regular,
                INK_2,
            )
            .into(),
        );
    } else {
        let can = !app.agent_draft.trim().is_empty();
        let route = routes
            .iter()
            .find(|r| r.0 == app.agent_route)
            .map(|r| r.1)
            .unwrap_or(routes[0].1);
        let input = chat_input(
            &app.agent_draft,
            &format!("Message {}", display_name(&a.name)),
            Msg::AgentDraft,
            Some(Msg::AgentSend),
        )
        .el();
        rows.push(input);
        let pick = picker(route, |r| Msg::OpenMenu(MenuKind::Route, r))
            .enabled(routes.len() > 1)
            .focus_now(app.refocus == Some(MenuKind::Route), Msg::Refocused)
            .access_name("Send by");
        rows.push(
            row![
                txt("Send by", SIZE_XS, Weight::Regular, INK_3),
                pick.el(),
                spacer(),
                filled("Send").on_press_if(can, Msg::AgentSend).el()
            ]
            .gap(S1)
            .fill_width(),
        );
    }
    if let Some((text, bad)) = &app.agent_notice {
        rows.push(
            txt(
                text.clone(),
                SIZE_XS,
                Weight::Regular,
                if *bad { WRONG } else { INK_2 },
            )
            .into(),
        );
    }
    Flex::new(Axis::Vertical, rows)
        .gap(S2)
        .padding(Insets::new(S2, S6, S5, S6))
        .el()
        .fill_width()
}
