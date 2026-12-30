//! The picker projects one catalog. Names and captions are never parsed to
//! recover a setting. Only a listed ID can be selected, saved or sent.
use super::{activity, parts::txt};
use crate::app::{ConsApp, Engine, Load, MenuKind, Msg};
use crate::backend::{LocalDetails, ModelInfo};
use crate::tokens::*;
use crate::widgets::{button::picker, menu::MenuItem};
use wisp::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Model,
    Edition,
    Release,
    Quant,
    File,
    Mode,
    Context,
}

const FIELDS: [Field; 6] = [
    Field::Model,
    Field::Edition,
    Field::Release,
    Field::Quant,
    Field::File,
    Field::Mode,
];

impl Field {
    pub fn title(self) -> &'static str {
        match self {
            Self::Model => "Model",
            Self::Edition => "Edition",
            Self::Release => "Release",
            Self::Quant => "Quantization",
            Self::File => "Source",
            Self::Mode => "Mode",
            Self::Context => "Context window",
        }
    }

    // Automatic has its own identity. Its predicted file is informative only.
    fn key(self, m: &ModelInfo) -> &str {
        let Some(d) = package(m) else {
            return if self == Self::Model { &m.id } else { "" };
        };
        match self {
            Self::Model => &d.family,
            Self::Edition => &d.edition,
            Self::Release => &d.release,
            Self::Quant => &d.format,
            Self::File => &d.location,
            Self::Mode if m.long_document() => "Documents",
            Self::Mode => "Standard",
            Self::Context => unreachable!("context choices belong to a package"),
        }
    }

    fn label(self, m: &ModelInfo) -> String {
        match self {
            Self::Model => name(m),
            Self::File => package(m).map_or_else(String::new, |d| {
                if d.source.is_empty() {
                    d.location.clone()
                } else {
                    d.source.clone()
                }
            }),
            _ => self.key(m).into(),
        }
    }
}

/// The program and address of a model someone else serves.
pub fn server(m: &ModelInfo) -> (&str, &str) {
    let base = m.id.split('#').next().unwrap_or_default();
    let host = base.split_once("://").map_or(base, |(_, host)| host);
    let name = m
        .description
        .as_deref()
        .and_then(|d| d.split_once(" at "))
        .map_or("Server", |(name, _)| name);
    (name, host)
}

pub fn package(m: &ModelInfo) -> Option<&LocalDetails> {
    m.local.as_ref().filter(|_| m.id != "auto")
}

pub fn label(m: &ModelInfo) -> String {
    let Some(d) = package(m) else {
        return m.name.clone();
    };
    let edition = if d.edition == "Standard" {
        ""
    } else {
        &d.edition
    };
    format!("{} {} {}", d.family, edition, d.release)
        .trim()
        .to_owned()
}

/// Keep the edition visible when the sidebar leaves a narrow composer.
/// The picker itself, search and the engine chooser retain the full name.
pub fn composer_label(m: &ModelInfo) -> String {
    let Some(d) = package(m) else { return label(m) };
    let name = match d.family.as_str() {
        "Qwen4 35B A3B" => "Qwen4",
        "Muse Glimmer 1.5 30B" => "Glimmer 1.5",
        "Inkling 2 Mini" => "Inkling 2",
        "MiniCPM5 15B A2.5B" => "MiniCPM5",
        "Mistral 5 Nano 95B" => "Mistral 5 Nano",
        "Mistral 5 Flash 422B" => "Mistral 5 Flash",
        "Qwen3.8 27B" => "Qwen3.8",
        _ => return label(m),
    };
    [name, &d.edition, &d.release]
        .into_iter()
        .filter(|s| !s.is_empty() && *s != "Standard")
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn name(m: &ModelInfo) -> String {
    package(m).map_or_else(|| m.name.clone(), |d| d.family.clone())
}

// Prefer the worker resolved for this chat over an Automatic prediction.
pub fn resolved(app: &ConsApp) -> Option<&ModelInfo> {
    let m = app.model()?;
    if m.id == "auto" && !app.context.model_id.is_empty() {
        if let Load::Ready(models) = &app.models {
            return models.iter().find(|m| m.id == app.context.model_id);
        }
    }
    Some(m)
}

pub(super) fn size(d: &LocalDetails) -> String {
    let n = d.bytes as f64;
    let size = if n < 1e8 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.1} GB", n / 1e9)
    };
    if d.parts > 1 {
        format!("{} files · {size}", d.parts)
    } else {
        size
    }
}

fn join(values: &[&str]) -> String {
    values
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn runtime(d: &LocalDetails) -> &str {
    if d.runtime == "Draconitic" {
        "Frost engine"
    } else if d.runtime == "Basalt" {
        "Basalt engine"
    } else if d.runtime == "llama-server" {
        "llama.cpp"
    } else if d.source.contains(&d.runtime) {
        ""
    } else {
        &d.runtime
    }
}

pub fn version(d: &LocalDetails) -> String {
    let edition = format!("{} {}", d.edition, d.release);
    join(&[edition.trim(), &d.format, &d.source, runtime(d)])
}

fn groups<'a>(
    models: &'a [ModelInfo],
    current: Option<&ModelInfo>,
    field: Field,
    engine: Engine,
) -> Vec<Vec<&'a ModelInfo>> {
    let mut groups: Vec<Vec<&ModelInfo>> = Vec::new();
    let parents = &FIELDS[..field as usize];
    for row in models {
        if row.id == "auto" || Engine::of(row) != engine {
            continue;
        }
        if !parents.is_empty()
            && current.is_none_or(|m| parents.iter().any(|f| f.key(m) != f.key(row)))
        {
            continue;
        }
        if let Some(group) = groups
            .iter_mut()
            .find(|g| field.key(g[0]) == field.key(row))
        {
            group.push(row);
        } else {
            groups.push(vec![row]);
        }
    }
    if field == Field::Release {
        groups.sort_by_cached_key(|g| {
            std::cmp::Reverse(
                field
                    .key(g[0])
                    .trim_start_matches('v')
                    .split('.')
                    .filter_map(|n| n.parse::<u32>().ok())
                    .collect::<Vec<_>>(),
            )
        });
    } else if field == Field::Model {
        groups.sort_by_cached_key(|g| {
            let rank = if !g[0].id.starts_with("file:") {
                3
            } else if g.iter().all(|m| m.unsupported_file()) {
                2
            } else {
                1
            };
            (rank, name(g[0]).to_lowercase())
        });
    }
    groups
}

pub(super) fn experimental(d: &LocalDetails) -> bool {
    // Mistral pages large expert banks from storage. The smallest Qwen3
    // releases also need extra review for multi-step requests.
    d.family.starts_with("Mistral") || d.family == "Qwen3 0.6B"
}

pub(super) fn capability(d: &LocalDetails) -> &'static str {
    match (experimental(d), d.tools) {
        (true, true) => "Experimental · Agent",
        (true, false) => "Experimental · Chat only",
        (false, true) => "Agent",
        (false, false) => "Chat only",
    }
}

fn preview(app: &ConsApp, field: Field, row: &ModelInfo, group: &[&ModelInfo]) -> String {
    if field == Field::File {
        return Field::File.key(row).into();
    }
    if row.unsupported_file() {
        return row
            .description
            .clone()
            .unwrap_or_else(|| "Details only".into());
    }
    let Some(d) = package(row) else {
        return row.description.clone().unwrap_or_default();
    };
    if field == Field::Mode {
        return if row.long_document() {
            format!(
                "{} · up to {} tokens, subject to memory",
                if app.custom_window().is_some() {
                    "Replaces custom window"
                } else {
                    "Long input"
                },
                activity::count(d.requested as u64)
            )
        } else {
            format!(
                "Everyday chat · {} tokens requested",
                activity::count(d.requested as u64)
            )
        };
    }
    let mut summary = Vec::new();
    if field == Field::Model {
        summary.push(capability(d).to_string());
    }
    // A cache copy is another source for the same weights. Distinguish
    // those choices from a different edition or quantization.
    let files = group.iter().copied().filter(|m| !m.long_document());
    let count = files.clone().count();
    if count > 1 {
        let ready = files.clone().filter(|m| !m.unsupported_file()).count();
        let same_release = files
            .clone()
            .all(|m| Field::Edition.key(m) == d.edition && Field::Release.key(m) == d.release);
        summary.push(if count != ready {
            format!("{ready} of {count} packages ready")
        } else if same_release {
            let formats = files
                .map(|m| Field::Quant.key(m))
                .collect::<std::collections::BTreeSet<_>>();
            if formats.len() == 1 {
                format!("{count} sources")
            } else {
                format!("{} formats", formats.len())
            }
        } else {
            format!("{count} packages")
        });
    }
    if field == Field::Model && (d.edition != "Standard" || !d.release.is_empty()) {
        summary.push(format!("{} {}", d.edition, d.release).trim().to_owned());
    }
    if field == Field::Edition && !d.release.is_empty() {
        summary.push(d.release.clone());
    }
    if field != Field::Quant {
        summary.push(d.format.clone());
    }
    if count <= 1 {
        summary.push(d.source.clone());
    }
    if d.loaded {
        summary.push("Loaded".into());
    }
    // When the row identifies a single package, show its size before
    // selection. A fixed window has no separate picker to discover later.
    if count == 1 && matches!(field, Field::Model | Field::Quant) {
        summary.push(size(d));
        if d.contexts.len() == 1 {
            summary.push(format!("{} tokens", activity::count(d.requested as u64)));
        }
    } else if !runtime(d).is_empty() && count <= 1 {
        summary.push(runtime(d).into());
    }
    let mut changes = Vec::new();
    if let Some(old) = app.model() {
        if old.long_document() && !row.long_document() {
            changes.push("Leaves Documents");
        }
        if app
            .custom_window()
            .is_some_and(|n| !d.contexts.iter().any(|c| c.tokens == n))
        {
            changes.push("Uses default window");
        }
        if app.tools && row.id != old.id {
            changes.push("Resets access");
        }
    }
    changes
        .into_iter()
        .map(str::to_owned)
        .chain(summary)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

// Two copies on one volume can even have the same filename. Put
// the first distinguishing path component next to the source name.
fn choice_label(models: &[ModelInfo], field: Field, row: &ModelInfo) -> String {
    let label = field.label(row);
    if field != Field::File {
        return label;
    }
    let path = field.key(row);
    let peers: Vec<_> = models
        .iter()
        .filter(|m| {
            field.key(m) != path
                && FIELDS[..field as usize]
                    .iter()
                    .all(|f| f.key(m) == f.key(row))
                && field.label(m) == label
        })
        .map(|m| field.key(m))
        .collect();
    if peers.is_empty() {
        return label;
    }
    for (i, part) in path.rsplit('/').enumerate() {
        if !part.is_empty() && peers.iter().all(|p| p.rsplit('/').nth(i) != Some(part)) {
            return join(&[&label, part]);
        }
    }
    path.to_owned()
}

pub fn items(app: &ConsApp, field: Field) -> Vec<MenuItem<Msg>> {
    let Load::Ready(models) = &app.models else {
        return vec![];
    };
    let current = app.model();
    if field == Field::Context {
        let Some(d) = current.and_then(package) else {
            return vec![];
        };
        return d
            .contexts
            .iter()
            .map(|c| {
                let text = if !c.id.starts_with("file:ctx:") {
                    "Default window · includes the reply"
                } else if d.contexts.last() == Some(c) {
                    "Model capacity · available memory checked at load"
                } else {
                    "Custom window · actual capacity depends on memory"
                };
                MenuItem::item(
                    format!("{} tokens", activity::count(c.tokens as u64)),
                    Some(text.to_string()),
                    c.tokens == d.requested,
                    Msg::PickModel(c.id.clone()),
                )
                .with_key(c.id.clone())
            })
            .collect();
    }
    let mut items = Vec::new();
    let query = app.local.query.to_lowercase();
    for mut group in groups(models, current, field, app.engine()) {
        if field == Field::Model {
            group.retain(|m| {
                let mut keywords = label(m);
                if let Some(d) = package(m) {
                    keywords.push_str(&format!(" {} {}", d.format, d.source));
                }
                let keywords = keywords.to_lowercase();
                query.split_whitespace().all(|q| keywords.contains(q))
            });
            if group.is_empty() {
                continue;
            }
        }
        let row = *group
            .iter()
            .min_by_key(|m| {
                let differs = |f: Field| current.is_some_and(|old| f.key(m) != f.key(old));
                // A Q8 choice in one family says nothing about the desired
                // edition, quantization or source in a different one.
                let new_family =
                    field == Field::Model && (current.is_none() || differs(Field::Model));
                (
                    m.id != app.status.model,
                    m.unsupported_file(),
                    differs(Field::Mode),
                    !new_family && differs(Field::Edition),
                    !new_family && differs(Field::Release),
                    !new_family && differs(Field::Quant),
                    !new_family && differs(Field::File),
                )
            })
            .unwrap();
        let detail = preview(app, field, row, &group);
        let label = choice_label(models, field, row);
        items.push(
            MenuItem::item(
                if row.unsupported_file() {
                    format!("{label} · Unavailable")
                } else {
                    label
                },
                Some(detail),
                row.id == app.status.model,
                Msg::PickModel(app.local_target(row)),
            )
            .with_key(field.key(row).into()),
        );
    }
    if field == Field::Model && items.is_empty() {
        items.push(MenuItem::note("No matching models."));
    }
    items
}

pub fn counts(app: &ConsApp) -> (usize, usize) {
    let Load::Ready(models) = &app.models else {
        return (0, 0);
    };
    let groups = groups(models, None, Field::Model, app.engine());
    let files = groups.iter().filter(|g| g[0].id.starts_with("file:"));
    (
        files
            .clone()
            .filter(|g| g.iter().any(|m| !m.unsupported_file()))
            .count(),
        files.count(),
    )
}

fn control(app: &ConsApp, field: Field, value: String) -> Element<Msg> {
    let kind = MenuKind::Local(field);
    picker(value, move |r| Msg::OpenMenu(kind, r))
        .access_name(field.title())
        .enabled(!app.busy())
        .focus_now(app.refocus == Some(kind), Msg::Refocused)
        .el()
}

pub fn settings(app: &ConsApp) -> Vec<Element<Msg>> {
    let Load::Ready(models) = &app.models else {
        return vec![];
    };
    let Some(row) = app.model() else {
        return vec![];
    };
    if row.id == "auto" {
        if row.context_window.is_none() {
            return vec![];
        }
        let label = resolved(app)
            .map(|m| {
                let action = if m.id == "auto" {
                    "Next"
                } else if app.context.window.is_some() {
                    "Selected"
                } else {
                    "Loading"
                };
                if let Some(d) = &m.local {
                    join(&[&format!("{action} · {}", d.family), &version(d)])
                } else {
                    m.description.clone().unwrap_or_else(|| m.name.clone())
                }
            })
            .unwrap_or_else(|| "Selected file unavailable. Check the drive and refresh.".into());
        return vec![txt(label, SIZE_S, Weight::Regular, INK_2).into()];
    }
    let Some(d) = package(row) else {
        return row
            .description
            .as_ref()
            .map(|s| txt(s, SIZE_XS, Weight::Regular, INK_2).into())
            .into_iter()
            .collect();
    };
    let mut result = Vec::new();
    let mut controls = Vec::new();
    let mut summary = Vec::new();
    for field in &FIELDS[1..] {
        let label = choice_label(models, *field, row);
        if groups(models, Some(row), *field, app.engine()).len() > 1 {
            controls.push(control(app, *field, label));
        } else if !label.is_empty() && *field != Field::Mode && label != "Standard" {
            summary.push(label);
        }
    }
    if d.contexts.len() > 1 {
        controls.push(control(
            app,
            Field::Context,
            format!("Window {}", activity::count(d.requested as u64)),
        ));
    }
    if !controls.is_empty() {
        result.push(
            Flex::new(Axis::Horizontal, controls)
                .gap(S2)
                .align(Align::Center)
                .wrap()
                .el()
                .fill_width(),
        );
    }
    // The engine already has a dedicated control above the panel.
    summary.push(size(d));
    summary.push(if row.unsupported_file() {
        "Unavailable".into()
    } else {
        capability(d).into()
    });
    if d.loaded {
        summary.push("Loaded".into())
    }
    if d.fixed_context {
        summary.push("Context set by environment".into())
    }
    if !app.show_context || d.fixed_context {
        result.push(txt(summary.join(" · "), SIZE_XS, Weight::Regular, INK_2).into());
    }
    result
}
