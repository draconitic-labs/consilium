//! Context is an observation, not a running sum of chat tokens. A turn may
//! make multiple requests, compact, or reuse part of its previous input.

use super::{catalog, parts::*};
use crate::app::{ConsApp, Msg, Place};
use crate::backend::{ModelInfo, TurnStats};
use crate::tokens::*;
use crate::widgets::Glyph;
use crate::widgets::button::{Rank, btn, outlined, quiet};
use wisp::prelude::*;

pub(super) fn count(n: u64) -> String {
    let mut s = n.to_string();
    for i in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(i, ',');
    }
    s
}

pub fn catalog_window(app: &ConsApp, m: &ModelInfo) -> String {
    if app.is_local() && m.unsupported_file() {
        return m
            .description
            .clone()
            .unwrap_or_else(|| "Unsupported by this engine".into());
    }
    if app.is_local() && (m.id == app.status.model || m.id == app.context.model_id) {
        if let Some(n) = app.context.window {
            return format!("{} tokens · active", count(n));
        }
    }
    match m.context_window.filter(|n| *n > 0) {
        Some(n) if app.is_local() && m.long_document() => format!("Up to {} tokens", count(n)),
        Some(n) if app.is_local() => format!("{} tokens · requested", count(n)),
        Some(n) => format!("{} tokens", count(n)),
        None if m.id == "auto" && app.is_local() => "At load".into(),
        None => "Unknown".into(),
    }
}

pub fn prompt_mode(app: &ConsApp) -> String {
    let mode = match (app.tools, app.study) {
        (true, true) => "Tools · Study paused",
        (true, false) => "Tools",
        (false, true) => "Study",
        (false, false) => "Chat",
    };
    if app.customized {
        format!("{mode} · Custom")
    } else {
        mode.to_owned()
    }
}

pub fn model_name(app: &ConsApp) -> String {
    if !app.is_local() {
        return app.model_label();
    }
    let Some(m) = catalog::resolved(app) else {
        return app.model_label();
    };
    if app.status.model == "auto" && m.id != "auto" {
        return format!(
            "Automatic · {}",
            catalog::name(m).replace(" · running at ", " · ")
        );
    }
    let Some(d) = catalog::package(m) else {
        return app.model_label();
    };
    [app.engine().label(), &d.family, &d.format]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn capacity(app: &ConsApp) -> Option<u64> {
    app.context.window.or_else(|| {
        let m = app.model()?;
        if app.is_local() && m.id == "auto" {
            return None;
        }
        m.context_window.filter(|n| *n > 0)
    })
}

fn occupancy(app: &ConsApp) -> Option<f32> {
    let n = app.context.window.filter(|n| *n > 0)?;
    Some(app.context.prompt? as f32 / n as f32)
}

pub fn context_value(app: &ConsApp) -> String {
    match (app.context.prompt, capacity(app)) {
        (Some(used), Some(n)) => format!("{} / {}", count(used), count(n)),
        (None, Some(n))
            if app.is_local()
                && app.context.window.is_none()
                && app.model().is_some_and(ModelInfo::long_document) =>
        {
            format!("Up to {}", count(n))
        }
        (None, Some(n)) if app.is_local() && app.context.window.is_none() => {
            format!("{} requested", count(n))
        }
        (None, Some(n)) => format!("{} tokens", count(n)),
        _ if app.is_local() && app.status.model == "auto" => "At load".into(),
        _ => "Unknown".into(),
    }
}

pub fn context_button(app: &ConsApp) -> Element<Msg> {
    let mut label = if app.is_local() && app.model().is_some_and(ModelInfo::unsupported_file) {
        "File details".to_string()
    } else {
        format!("Context · {}", context_value(app))
    };
    if !app.compacting() && app.compaction_notice.is_some() {
        label.push_str(" · Compacted");
    }
    let percent = occupancy(app).map(|v| (v * 100.0).ceil().clamp(0.0, 100.0) as u8);
    quiet(&label)
        .lead(Glyph::Context(percent))
        .disclosure(app.show_context)
        .access_name(format!(
            "{} {label}",
            if app.show_context { "Hide" } else { "Show" }
        ))
        .on_press(Msg::ToggleContext)
        .el()
}

pub fn context_panel(app: &ConsApp) -> Element<Msg> {
    let c = &app.context;
    let mut lines: Vec<Element<Msg>> = Vec::new();
    let unavailable = app.is_local() && app.model().is_some_and(ModelInfo::unsupported_file);
    let summary = match (capacity(app), c.prompt) {
        _ if unavailable => "Unavailable for chat".into(),
        (Some(0), _) => "No usable context reported".to_string(),
        (Some(n), Some(used)) => {
            let pct = 100.0 * used as f64 / n as f64;
            format!("Input  {} / {} tokens  ·  {pct:.1}%", count(used), count(n))
        }
        (Some(n), None) => format!("{} tokens  ·  Input not measured", count(n)),
        _ if app.is_local() && app.status.model == "auto" => "Limit set at load".into(),
        _ => "Window not reported".into(),
    };
    lines.push(
        row![
            region_label(if unavailable {
                "Local package"
            } else {
                "Context window"
            })
            .color(INK_2),
            spacer(),
            mono_txt(summary, SIZE_XS, CORONA)
        ]
        .align(Align::Center)
        .fill_width(),
    );
    if let Some(ratio) = occupancy(app) {
        lines.push(Element::new(Progress::new(ratio).height(3.0)).fill_width());
    }
    let mut source = match c.window {
        Some(_) => {
            let mut words = vec![format!("{} profile", c.profile)];
            words.push(match c.reported {
                Some(n)
                    if app.is_local()
                        && app.model().is_some_and(|m| {
                            m.id.starts_with("file:")
                                && m.context_window.is_some_and(|requested| n < requested)
                        }) =>
                {
                    format!("{} available after model and memory limits", count(n))
                }
                Some(n) => format!("Engine reported {}", count(n)),
                None => "Configured window".into(),
            });
            if let Some(n) = c.output_limit {
                words.push(format!("Reply allowance {}", count(n)));
            }
            words.join("  ·  ")
        }
        None if !app.is_local() => "Provider catalog · Live usage unavailable".into(),
        None if app.model().is_some_and(ModelInfo::long_document) => {
            "Long document · Input and reply share this limit. Free memory determines the active window at load.".into()
        }
        None if capacity(app).is_some() => {
            "Input and reply share this limit. The engine confirms capacity at load.".into()
        }
        None => "The context limit is confirmed when the model loads.".into(),
    };
    if app.is_local()
        && !c.active
        && app.stream.is_none()
        && c.window != Some(0)
        && app.local_issue().is_none()
    {
        source.push_str(" Send a message to activate local context.");
    }
    if !unavailable {
        lines.push(txt(source, SIZE_S, Weight::Regular, INK_2).into());
    }
    if let Some(summary) = &c.accelerator {
        lines.push(mono_txt(summary.clone(), SIZE_XS, CORONA).into());
    }
    if let Some(d) = catalog::resolved(app).and_then(|m| m.local.as_ref()) {
        let mut file = format!("{} · {}", catalog::version(d), catalog::size(d));
        if !d.runtime.is_empty()
            && c.window.is_some()
            && !app.model().is_some_and(ModelInfo::long_document)
        {
            file.push_str(&format!(" · {} requested", count(d.requested as u64)));
        }
        lines.push(txt(file, SIZE_S, Weight::Medium, INK).into());
        lines.push(txt(&d.location, SIZE_XS, Weight::Regular, INK_2).into());
    }
    if let Some([from, to]) = c.last_compaction {
        lines.push(
            mono_txt(
                format!(
                    "Last compaction  {} → {} message bytes",
                    count(from as u64),
                    count(to as u64)
                ),
                SIZE_XS,
                INK_2,
            )
            .into(),
        );
    }
    // A long path and extra telemetry scroll without displacing actions.
    let info = Flex::new(Axis::Vertical, lines)
        .gap(S2)
        .padding(Insets::new(0.0, S3, 0.0, 0.0))
        .el()
        .fill_width();
    let mut lines = vec![
        container(scroll(info))
            .max_height(CONTROL * 3.0)
            .el()
            .fill_width(),
    ];
    if app.is_local() && !unavailable {
        let available = c.active && !app.busy();
        lines.push(
            row![
                quiet(format!("Instructions · {}", prompt_mode(app)))
                    .on_press_if(!app.busy(), Msg::InspectInstructions)
                    .el(),
                spacer(),
                quiet("Inspect context")
                    .on_press_if(available, Msg::InspectContext)
                    .el(),
                spacer(),
                outlined("Compact now")
                    .on_press_if(available, Msg::CompactContext)
                    .el()
            ]
            .align(Align::Center)
            .fill_width(),
        );
    }
    container(Flex::new(Axis::Vertical, lines).gap(S2).el().fill_width())
        .background(GROUND.with_alpha(0.94))
        .padding(Insets::new(S3, S3, S2, S3))
        .el()
        .fill_width()
}

fn duration(ms: u64) -> String {
    match ms {
        0..=99 => format!("{ms} ms"),
        100..=59_999 => format!("{:.1} s", ms as f64 / 1000.0),
        60_000..=3_599_999 => format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60),
        _ => format!(
            "{}h {:02}m {:02}s",
            ms / 3_600_000,
            (ms / 60_000) % 60,
            (ms / 1000) % 60
        ),
    }
}

fn call_summary(stats: &TurnStats) -> Vec<String> {
    let mut items = Vec::new();
    let calls = u64::from(stats.completed) + u64::from(stats.failed) + u64::from(stats.skipped);
    if calls > 0 {
        items.push(format!(
            "{calls} tool call{}",
            if calls == 1 { "" } else { "s" }
        ));
    }
    if stats.failed > 0 {
        items.push(format!("{} failed", stats.failed));
    }
    if stats.skipped > 0 {
        items.push(format!("{} skipped", stats.skipped));
    }
    items
}

fn usage(stats: &TurnStats) -> Option<String> {
    let mut items = Vec::new();
    if let Some(n) = stats.window {
        items.push(format!("Window {}", count(n)));
    }
    if let Some(ms) = stats.request_ms {
        items.push(format!("Request {}", duration(ms)));
    }
    let mut tokens = Vec::new();
    for (total, label, subset, kind) in [
        (stats.prompt, "input", stats.cached, "cached"),
        (stats.output, "output", stats.reasoning, "reasoning"),
    ] {
        match (total, subset) {
            (Some(n), Some(m)) => {
                tokens.push(format!("{} {label} ({} {kind})", count(n), count(m)))
            }
            (Some(n), None) => tokens.push(format!("{} {label}", count(n))),
            (None, Some(m)) => tokens.push(format!("{} {kind}", count(m))),
            _ => {}
        }
    }
    let mut lines = Vec::new();
    if !items.is_empty() || !tokens.is_empty() {
        let scope = if stats.steps > 1 {
            format!("Last of {} requests", stats.steps)
        } else {
            "Tokens".into()
        };
        items.insert(0, scope);
        lines.push(items.join("  ·  "));
    }
    if !tokens.is_empty() {
        lines.push(tokens.join("  ·  "));
    }
    if let Some(rate) = stats.decode_tenths {
        lines.push(format!("Decode  {:.1} tok/s", rate as f64 / 10.0));
    } else if let (Some(n), Some(ms)) = (stats.output, stats.request_ms) {
        if ms > 0 && n > 0 {
            lines.push(format!(
                "Request  {:.1} output tok/s including prefill",
                1000.0 * n as f64 / ms as f64
            ));
        }
    }
    if let Some(ms) = stats.first_text_ms {
        lines.push(format!("First answer text  {} after send", duration(ms)));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn disclosure(
    app: &ConsApp,
    index: usize,
    thinking: Option<&str>,
    preview: &str,
    stats: Option<&TurnStats>,
    live: bool,
) -> Vec<Element<Msg>> {
    let thought = thinking.map(str::trim).filter(|t| !t.is_empty());
    let stream = app.stream.as_ref().filter(|_| live);
    let stats = stream.map(|s| &s.run.stats).or(stats);
    let preview = preview.trim();
    let open = match app.place {
        Place::Chat => app.open_reasoning.contains(&index),
        Place::Agents => app.open_feed_thoughts.contains(&index),
    };
    let mut parts = Vec::new();
    let mut summary = Vec::new();
    if let Some(s) = stream {
        let ms = s.run.elapsed_ms();
        if ms < 60_000 {
            summary.push(format!("{} s elapsed", ms / 1000));
        } else {
            summary.push(format!("{} elapsed", duration(ms)));
        }
        if let Some(n) = s.run.load_bytes.filter(|_| s.label() == "Starting engine") {
            if n < 1 << 30 {
                summary.push(format!("{} MiB read from disk", n.div_ceil(1 << 20)));
            } else {
                summary.push(format!("{:.1} GiB read from disk", n as f64 / 1073741824.0));
            }
        }
        if let Some(n) = s.run.load_percent.filter(|_| s.label() == "Loading model") {
            summary.push(format!("{n}% loaded"))
        }
        if let Some((n, rate)) = s
            .run
            .decoding
            .filter(|_| matches!(s.label(), "Generating" | "Thinking" | "Answering"))
        {
            summary.push(format!(
                "{} generated · {:.1} tok/s",
                count(n),
                rate as f64 / 10.
            ));
        }
        if matches!(s.label(), "Starting engine" | "Loading model")
            && catalog::resolved(app)
                .and_then(|m| m.local.as_ref())
                .is_some_and(|d| d.bytes >= 50_000_000_000)
        {
            summary.push("First load can take minutes".into());
        }
        if let Some((read, total)) = s.run.prefill.filter(|_| s.label() == "Reading prompt") {
            summary.push(format!("Read {} / {} tokens", count(read), count(total)));
            if let Some(rate) = s.run.prefill_rate() {
                summary.push(format!("{rate:.1} input tok/s"));
            }
        } else if s.label() == "Reading prompt"
            && let Some(total) = app.context.prompt
        {
            summary.push(format!("{} input tokens", count(total)));
        }
        if let Some(name) = s.run.tool {
            summary.push(name.to_string());
        }
        if let Some(before) = s.run.compacting.filter(|_| app.compacting()) {
            summary.push(format!(
                "{} message bytes before compaction",
                count(before as u64)
            ));
        }
    } else if let Some(stats) = stats {
        summary.push(duration(stats.elapsed_ms));
    }
    if let Some(stats) = stats {
        summary.extend(call_summary(stats));
        if !live && stats.steps > 1 {
            summary.push(format!("{} requests", stats.steps));
        }
    }
    let mut line = Vec::new();
    if let Some(s) = stream {
        line.push(crate::widgets::pill::pill(s.label(), CORONA, true).el());
    }
    let details = app.open_details.contains(&index);
    let info = stats.and_then(usage);
    let mut toggle = |label: &str, icon, expanded, msg| {
        line.push(
            btn(label, Rank::Disclosure)
                .lead(icon)
                .disclosure(expanded)
                .access_name(format!(
                    "{} {}",
                    if expanded { "Hide" } else { "Show" },
                    label.to_lowercase()
                ))
                .on_press(msg)
                .el(),
        );
    };
    if thought.is_some() {
        toggle(
            "Thoughts",
            Glyph::Thought,
            open,
            Msg::ToggleReasoning(index),
        );
    }
    if !preview.is_empty() {
        toggle(
            "Activity",
            Glyph::Activity,
            details,
            Msg::ToggleDetails(index),
        );
    } else if info.is_some() {
        toggle(
            "Details",
            Glyph::Details,
            details,
            Msg::ToggleDetails(index),
        );
    }
    if !summary.is_empty() {
        line.push(mono_txt(summary.join("  ·  "), SIZE_XS, INK_3).into());
    }
    if !line.is_empty() {
        parts.push(
            Flex::new(Axis::Horizontal, line)
                .gap(S3)
                .align(Align::Center)
                .wrap()
                .el()
                .fill_width(),
        );
    }
    if let Some(stats) = stats.filter(|_| !live || !app.compacting()) {
        if let Some([from, to]) = stats.last_compaction {
            let prefix = if stats.compactions > 1 {
                format!("Compacted {} times · Latest", stats.compactions)
            } else {
                "Context compacted".into()
            };
            parts.push(
                txt(
                    format!(
                        "{prefix} · {} → {} message bytes",
                        count(from as u64),
                        count(to as u64)
                    ),
                    SIZE_S,
                    Weight::Medium,
                    CORONA,
                )
                .into(),
            );
        }
        if stats.unchanged {
            parts.push(note("Compaction could not reduce this request further."));
        }
    }
    if let Some(t) = thought.filter(|_| open) {
        // Only model-supplied thought events enter this bubble.
        let mut bubble = vec![
            txt(t, SIZE_S, Weight::Regular, INK_2)
                .line_height(LEADING)
                .into(),
        ];
        if t.len() > 600 || t.lines().count() > 6 {
            bubble.push(
                row![
                    quiet("Collapse thoughts")
                        .on_press(Msg::ToggleReasoning(index))
                        .el()
                ]
                .into(),
            );
        }
        parts.push(
            container(Flex::new(Axis::Vertical, bubble).gap(S2).el())
                .background(RAISED)
                .radius(S4)
                .padding(Insets::xy(S4, S3))
                .el(),
        );
    }
    if details {
        let mut body = Vec::new();
        if !preview.is_empty() {
            body.push(region_rule("Activity · this window"));
            body.push(mono_txt(preview, SIZE_XS, INK_2).into());
        }
        if let Some(info) = info {
            body.push(mono_txt(info, SIZE_XS, INK_3).into());
        }
        if preview.len() > 500 || preview.lines().count() > 6 {
            body.push(
                row![
                    quiet("Collapse activity")
                        .on_press(Msg::ToggleDetails(index))
                        .el()
                ]
                .into(),
            );
        }
        if !body.is_empty() {
            parts.push(barred(
                Flex::new(Axis::Vertical, body).gap(S2).el().fill_width(),
                LINE,
            ));
        }
    }
    parts
}
