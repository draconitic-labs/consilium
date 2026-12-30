//! Local sessions start by choosing the worker. An approval is attached to
//! a single live request and displayed as plain text outside the transcript.
use super::{catalog, parts::*};
use crate::app::{ConsApp, Engine, FolderKind, Load, LocalMsg as L, MenuKind, Msg};
use crate::backend::{AccessMode, Approval, Decision, ModelInfo, Placement};
use crate::tokens::*;
use crate::widgets::{
    button::{filled, outlined, picker, quiet},
    menu::MenuItem,
    toggle,
};
use wisp::prelude::*;

pub(super) fn engines(app: &ConsApp) -> Vec<MenuItem<Msg>> {
    app.local_choices()
        .into_iter()
        .map(|(e, m)| {
            let current = app.engine() == e
                && (e != Engine::Server
                    || app.model().map(|old| catalog::server(old).1) == Some(catalog::server(m).1));
            MenuItem::item(
                choice_name(e, m),
                Some(selection(app, m)),
                current,
                Msg::PickModel(app.local_target(m)),
            )
        })
        .collect()
}

pub(super) fn permissions(app: &ConsApp) -> Vec<MenuItem<Msg>> {
    AccessMode::ALL
        .into_iter()
        .filter(|a| !a.host() || app.engine().managed())
        .map(|a| {
            MenuItem::item(
                a.label(),
                Some(a.description().into()),
                app.local.access.settings().mode == a,
                Msg::Local(L::Access(a)),
            )
        })
        .collect()
}

/// A running server goes by its own name, "Ollama" or "LM Studio".
fn choice_name(engine: Engine, m: &ModelInfo) -> String {
    if engine == Engine::Server {
        catalog::server(m).0.to_owned()
    } else {
        engine.label().to_owned()
    }
}

fn selection(app: &ConsApp, m: &ModelInfo) -> String {
    let model = catalog::label(m);
    if m.local.is_none() {
        return model;
    }
    let mode = if m.long_document() {
        "Documents"
    } else {
        "Standard"
    };
    if let Some(tokens) = app.custom_window()
        && m.local
            .as_ref()
            .is_some_and(|d| d.contexts.iter().any(|c| c.tokens == tokens))
    {
        return format!("{model} · {} tokens", super::activity::count(tokens as u64));
    }
    format!("{model} · {mode}")
}

fn card(content: Element<Msg>) -> Element<Msg> {
    row![
        spacer(),
        container(content)
            .padding(Insets::xy(S5, S4))
            .max_width(COLUMN_W)
            .background(GROUND.with_alpha(0.97))
            .radius(S3),
        spacer()
    ]
    .fill_width()
}

pub(super) fn choose(app: &ConsApp) -> Element<Msg> {
    let choices = app.local_choices();
    let mut rows: Vec<Element<Msg>> = vec![
        row![
            picker("Local agent", |r| Msg::OpenMenu(MenuKind::Provider, r))
                .enabled(!app.busy())
                .el(),
            spacer(),
            region_label(match &app.models {
                Load::Ready(_) if choices.is_empty() => "No local model yet",
                Load::Ready(_) => "Choose where the model runs",
                _ => "Looking for local models",
            })
        ]
        .align(Align::Center)
        .fill_width(),
    ];
    let Load::Ready(models) = &app.models else {
        return card(Flex::new(Axis::Vertical, rows).gap(S3).el().fill_width());
    };
    if choices.is_empty() {
        rows.extend(first_steps(models));
        return card(Flex::new(Axis::Vertical, rows).gap(S3).el().fill_width());
    }
    for (i, (engine, m)) in choices.iter().enumerate() {
        let detail = match catalog::package(m) {
            Some(d) => format!("{} · {}", d.format, catalog::capability(d)),
            None => {
                let (_, host) = catalog::server(m);
                let n = models
                    .iter()
                    .filter(|o| Engine::of(o) == Engine::Server && catalog::server(o).1 == host)
                    .count();
                format!("{host} · {n} {}", if n == 1 { "model" } else { "models" })
            }
        };
        let name = choice_name(*engine, m);
        let button = if i == 0 { filled(name) } else { outlined(name) };
        rows.push(
            row![
                button
                    .on_press_if(!app.busy(), Msg::PickModel(app.local_target(m)))
                    .el()
                    .width(Length::Px(130.0)),
                col![
                    txt(selection(app, m), SIZE_S, Weight::Medium, INK),
                    txt(detail, SIZE_XS, Weight::Regular, INK_2)
                ]
                .gap(S1)
                .fill_width(),
            ]
            .gap(S4)
            .align(Align::Center)
            .fill_width(),
        );
    }
    let first = choice_name(choices[0].0, choices[0].1);
    rows.push(
        txt(
            match choices.get(1) {
                Some((e, m)) => format!(
                    "Enter for {first} · Shift+Enter for {} · Tools start off",
                    choice_name(*e, m)
                ),
                None => format!("Press Enter for {first}. Tools start off."),
            },
            SIZE_S,
            Weight::Regular,
            INK_2,
        )
        .into(),
    );
    card(Flex::new(Axis::Vertical, rows).gap(S3).el().fill_width())
}

/// Nothing on this computer can answer yet. Say what would, starting with
/// what is already here.
fn first_steps(models: &[ModelInfo]) -> Vec<Element<Msg>> {
    let files = models
        .iter()
        .filter(|m| m.id.starts_with("file:"))
        .collect::<Vec<_>>();
    let mut steps = Vec::new();
    if let Some(m) = files.first() {
        let n = files.len();
        steps.push((
            format!("{n} model {} found", if n == 1 { "file" } else { "files" }),
            m.description.clone().unwrap_or_default(),
        ));
    }
    steps.push((
        "Ollama, LM Studio, Jan, vLLM, KoboldCpp".into(),
        "Start the program with a model. It appears here within seconds.".into(),
    ));
    if files.is_empty() {
        steps.push((
            "GGUF files".into(),
            "Put them in ~/models and llama-server on PATH.".into(),
        ));
    }
    steps
        .into_iter()
        .map(|(title, text)| {
            col![
                txt(title, SIZE_S, Weight::Medium, INK),
                txt(text, SIZE_S, Weight::Regular, INK_2)
            ]
            .gap(S1)
            .fill_width()
            .into()
        })
        .collect()
}

pub(super) fn warning(mode: AccessMode) -> Element<Msg> {
    let warning = if mode == AccessMode::FullPc {
        "The agent can run programs, change and delete files, read credentials and use the network as your user, without asking."
    } else {
        "The agent can read private files without asking. You review each change or command. Approved commands run outside the sandbox with your account and network access."
    };
    card(
        col![
            txt(
                format!("{} for this chat", mode.label()),
                SIZE_M,
                Weight::SemiBold,
                ATTENTION
            ),
            txt(warning, SIZE_S, Weight::Regular, INK),
            row![
                quiet("Cancel").on_press(Msg::Local(L::CancelHost)).el(),
                spacer(),
                outlined(format!("Enable {}", mode.label()))
                    .on_press(Msg::Local(L::ConfirmHost(mode)))
                    .el()
            ]
            .fill_width()
        ]
        .gap(S3)
        .fill_width(),
    )
}

pub(super) fn approval(app: &ConsApp, request: &Approval) -> Element<Msg> {
    let decide = |choice| Msg::Local(L::Decide(request.clone(), choice));
    let stop = app
        .stream
        .as_ref()
        .map_or(Msg::Ignore, |s| Msg::Stop(s.request_id.clone()));
    card(
        col![
            row![
                txt(&request.title, SIZE_M, Weight::SemiBold, ATTENTION)
                    .el()
                    .fill_width(),
                quiet("Stop").on_press(stop).el()
            ]
            .align(Align::Center)
            .fill_width(),
            container(scroll(
                mono_txt(&request.detail, SIZE_S, INK).el().fill_width()
            ))
            .max_height(190.0)
            .background(FIELD)
            .padding(Insets::xy(S3, S2))
            .radius(RADIUS)
            .el()
            .fill_width(),
            txt(
                "Session approval applies only to the identical action and target in this chat.",
                SIZE_S,
                Weight::Regular,
                INK_2
            ),
            row![
                outlined("Deny").on_press(decide(Decision::Deny)).el(),
                spacer(),
                quiet("Allow for session")
                    .on_press(decide(Decision::Session))
                    .el(),
                filled("Allow once").on_press(decide(Decision::Once)).el()
            ]
            .gap(S2)
            .fill_width()
        ]
        .gap(S2)
        .fill_width(),
    )
}

pub(super) fn tuning(app: &ConsApp, kind: MenuKind) -> (&'static str, Vec<MenuItem<Msg>>) {
    use MenuKind::*;
    let model = app.local.tuning;
    if kind == Placement {
        let alternate = if app.engine() == crate::app::Engine::Basalt {
            (
                "Map experts from disk",
                crate::backend::Placement::MapExperts,
            )
        } else {
            ("CUDA and RAM only", crate::backend::Placement::WithoutAmd)
        };
        return (
            "Placement",
            [("Automatic", crate::backend::Placement::Auto), alternate]
                .into_iter()
                .map(|(label, p)| {
                    MenuItem::item(
                        label,
                        None,
                        model.placement == p,
                        Msg::Local(L::Tune(crate::backend::LocalTuning {
                            placement: p,
                            ..model
                        })),
                    )
                })
                .collect(),
        );
    }
    let (name, values): (&str, &[u16]) = match kind {
        Temperature => (
            "Temperature",
            &[
                0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 200,
            ],
        ),
        TopP => ("Top P", &[10, 25, 50, 70, 80, 85, 90, 95, 98, 100]),
        TopK => ("Top K", &[0, 1, 5, 10, 20, 40, 50, 64, 100, 200]),
        _ => unreachable!(),
    };
    let preset = app
        .model()
        .and_then(catalog::package)
        .and_then(|d| d.sampling(app.tools, &app.status.effort))
        .map(|s| match kind {
            Temperature => format!("{:.2}", s.temperature),
            TopP => format!("{:.2}", s.top_p),
            TopK if s.top_k == 0 => "Off".to_owned(),
            TopK => s.top_k.to_string(),
            _ => unreachable!(),
        });
    let items = std::iter::once(None)
        .chain(values.iter().copied().map(Some))
        .map(|value| {
            let mut t = model;
            match kind {
                Temperature => t.temperature_hundredths = value,
                TopP => t.top_p_hundredths = value,
                TopK => t.top_k = value,
                _ => unreachable!(),
            }
            let text = match value {
                None => preset.as_ref().map_or_else(
                    || "Engine default".to_owned(),
                    |value| format!("Default {value}"),
                ),
                Some(0) if kind == TopK => "Off".to_owned(),
                Some(k) if kind == TopK => k.to_string(),
                Some(n) => format!("{:.2}", f64::from(n) / 100.),
            };
            MenuItem::item(text, None, t == model, Msg::Local(L::Tune(t)))
        })
        .collect();
    (name, items)
}

fn advanced(app: &ConsApp) -> Element<Msg> {
    let mut controls = Vec::new();
    let mut fields = vec![MenuKind::Temperature, MenuKind::TopP, MenuKind::TopK];
    if app
        .model()
        .and_then(catalog::package)
        .is_some_and(|d| d.family == "Qwen4 35B A3B")
        && matches!(app.engine(), Engine::Basalt | Engine::Frost)
    {
        fields.push(MenuKind::Placement);
    }
    for kind in fields {
        let (title, options) = tuning(app, kind);
        let current = options
            .into_iter()
            .find(|o| o.current)
            .map(|o| o.label)
            .unwrap_or_default();
        let text = match (kind, app.local.tuning.placement) {
            (MenuKind::Placement, Placement::Auto) => "Placement · Auto".into(),
            (MenuKind::Placement, _) => current,
            _ => format!("{title} · {current}"),
        };
        controls.push(
            picker(text, move |r| Msg::OpenMenu(kind, r))
                .enabled(!app.busy())
                .access_name(title)
                .focus_now(app.refocus == Some(kind), Msg::Refocused)
                .el(),
        );
    }
    Flex::new(Axis::Horizontal, controls)
        .gap(S2)
        .align(Align::Center)
        .wrap()
        .el()
        .fill_width()
}

pub(super) fn settings(app: &ConsApp) -> Element<Msg> {
    let s = app.local.access.settings();
    let folder = s
        .workspace
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            if s.mode.host() {
                "Home folder".into()
            } else {
                std::env::var("CONSILIUM_LOCAL_WORKSPACE")
                    .ok()
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "Consilium scratch folder".into())
            }
        });
    let mut rows = catalog::settings(app);
    let mut actions = vec![];
    let mode = s.mode;
    if mode != AccessMode::Chat {
        rows.push(
            txt(
                format!(
                    "{}  ·  {folder}",
                    if mode.host() {
                        "Start in"
                    } else if mode == AccessMode::Inspect {
                        "Inspect"
                    } else {
                        "Workspace"
                    }
                ),
                SIZE_S,
                Weight::Medium,
                INK,
            )
            .into(),
        );
        if !mode.host() {
            for p in &s.read {
                rows.push(
                    txt(
                        format!("Read only  ·  {}", p.display()),
                        SIZE_XS,
                        Weight::Regular,
                        INK_2,
                    )
                    .into(),
                );
            }
        }
        let busy = app.busy();
        actions.push(
            outlined("Choose folder")
                .on_press_if(!busy, Msg::Local(L::Folder(FolderKind::Workspace)))
                .el(),
        );
        if !mode.host() {
            actions.push(
                quiet("Add read folder")
                    .on_press_if(!busy, Msg::Local(L::Folder(FolderKind::Read)))
                    .el(),
            );
        }
        if matches!(mode, AccessMode::Workspace | AccessMode::WorkspaceAuto) {
            for p in &s.write {
                rows.push(
                    txt(
                        format!("Read and write  ·  {}", p.display()),
                        SIZE_XS,
                        Weight::Regular,
                        INK_2,
                    )
                    .into(),
                );
            }
            actions.push(
                quiet("Add write folder")
                    .on_press_if(!busy, Msg::Local(L::Folder(FolderKind::Write)))
                    .el(),
            );
        }
        if s.workspace.is_some() || !s.read.is_empty() || !s.write.is_empty() {
            actions.push(
                quiet("Reset folders")
                    .on_press_if(!busy, Msg::Local(L::ClearFolders))
                    .el(),
            );
        }
        if matches!(mode, AccessMode::Workspace | AccessMode::WorkspaceAuto) {
            actions.push(
                toggle::switch(
                    "Network",
                    s.network,
                    (!busy).then_some(Msg::Local(L::Network)),
                )
                .el(),
            );
        }
        let n = app.local.access.grant_count();
        if n > 0 {
            actions.push(
                quiet(format!("Revoke approvals ({n})"))
                    .on_press_if(!busy, Msg::Local(L::Revoke))
                    .el(),
            );
        }
        rows.push(
            Flex::new(Axis::Horizontal, actions)
                .gap(S2)
                .align(Align::Center)
                .wrap()
                .el()
                .fill_width(),
        );
    }
    if app.model().is_some_and(|m| !m.unsupported_file()) {
        rows.push(advanced(app));
    }
    rows.push(
        txt(
            mode.description(),
            SIZE_XS,
            Weight::Regular,
            if mode.host() { ATTENTION } else { INK_2 },
        )
        .into(),
    );
    // Keep a long storage path from pushing the controls below the fold.
    if let Some(d) = app.model().and_then(catalog::package) {
        const MODEL_PATH_COPY: u64 = 1;
        let label = if app.copied == Some(MODEL_PATH_COPY) {
            "Copied"
        } else {
            ""
        };
        rows.push(
            row![
                txt(&d.location, SIZE_XS, Weight::Regular, INK_2)
                    .el()
                    .fill_width(),
                quiet(label)
                    .lead(crate::widgets::Glyph::Copy)
                    .access_name("Copy model path")
                    .on_press(Msg::Copy(d.location.clone(), MODEL_PATH_COPY))
                    .el()
            ]
            .align(Align::Start)
            .gap(S2)
            .fill_width(),
        );
    }
    container(scroll(
        Flex::new(Axis::Vertical, rows).gap(S2).el().fill_width(),
    ))
    .padding(Insets::xy(S3, S2))
    .background(FIELD)
    .radius(RADIUS)
    .max_height(216.0)
    .el()
    .fill_width()
}
