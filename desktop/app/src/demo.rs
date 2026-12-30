//! `consilium --shots <dir>`: draws every view with made-up content into PNG
//! files, without a display and without a backend, so the interface can be
//! checked without touching saved chats, agents or providers. Nothing
//! here is shown in normal use.

use crate::app::*;
use crate::backend::*;
use crate::util;
use std::path::Path;
use wisp::event::{Key, KeyEvent, Modifiers};
use wisp::geom::Rect;
use wisp::prelude::*;

fn provider(id: &str, name: &str, local: bool, agent: bool) -> ProviderInfo {
    ProviderInfo {
        id: id.into(),
        name: name.into(),
        // As the catalog in core/src/providers.rs names them.
        vendor: match id {
            "claude" => "Anthropic",
            "codex" => "OpenAI",
            "gemini" => "Google",
            "local" => "This computer",
            _ => "",
        }
        .into(),
        adapter_state: String::new(),
        auth: String::new(),
        binary: String::new(),
        login_command: String::new(),
        status_command: None,
        model_family: String::new(),
        docs_url: String::new(),
        note: String::new(),
        installed: true,
        configured: true,
        available: true,
        active: true,
        local,
        supports_chat: true,
        supports_agent: agent,
        privacy_score: 0,
        cost_score: 0,
        latency_score: 0,
        reasoning_score: 0,
        tool_score: 0,
        context_window: 0,
    }
}

fn efforts() -> Vec<EffortInfo> {
    [
        ("default", "Default"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("xhigh", "Extra high"),
    ]
    .iter()
    .map(|(id, label)| EffortInfo {
        id: (*id).into(),
        label: (*label).into(),
        description: String::new(),
        default: *id == "default",
    })
    .collect()
}

fn model(id: &str, name: &str, ctx: u64) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: name.into(),
        description: None,
        context_window: Some(ctx),
        local: None,
        supports_effort: true,
        efforts: efforts(),
    }
}

fn local_file(
    id: &str,
    family: &str,
    release: &str,
    format: &str,
    source: &str,
    ctx: u32,
) -> ModelInfo {
    let location = id.trim_start_matches("file:").trim_start_matches("long:");
    let enabled = ctx > 0;
    let contexts = if enabled && !id.starts_with("file:long:") && ctx > 4096 {
        vec![
            ContextChoice {
                tokens: 4096,
                id: format!("file:ctx:4096:{location}"),
            },
            ContextChoice {
                tokens: ctx,
                id: id.into(),
            },
        ]
    } else {
        Vec::new()
    };
    ModelInfo {
        local: Some(LocalDetails {
            family: family.into(),
            edition: if release.is_empty() {
                "Standard"
            } else {
                "Unbound"
            }
            .into(),
            release: release.into(),
            format: format.into(),
            source: source.into(),
            location: location.into(),
            bytes: 45_000_000_000,
            parts: 2,
            runtime: if enabled { "Draconitic" } else { "" }.into(),
            profile_key: family.into(),
            tools: enabled,
            loaded: false,
            contexts,
            requested: ctx,
            fixed_context: false,
        }),
        context_window: enabled.then_some(ctx as u64),
        supports_effort: enabled,
        efforts: if enabled { efforts() } else { vec![] },
        // A deliberately unrelated caption exercises structured selection.
        ..model(id, "Display label", ctx as u64)
    }
}

fn qwen4(id: &str, ctx: u32) -> ModelInfo {
    local_file(id, "Qwen4 35B A3B", "v2.0", "Q4_K_M", "Home", ctx)
}

/// Local catalog with a document choice and an unsupported file.
fn local_models(running: bool) -> Vec<ModelInfo> {
    let first = qwen4("file:/models/qwen4.gguf", 65_536);
    let mut v = vec![
        ModelInfo {
            local: first.local.clone(),
            ..model("auto", "Automatic", 65_536)
        },
        first,
        local_file("file:Qwen3-8B", "Qwen3 8B", "", "Q4_K_M", "Home", 16_384),
        qwen4("file:long:/models/qwen4.gguf", 1_048_576),
        local_file(
            "file:SmolLM2.gguf",
            "SmolLM2 135M",
            "",
            "BF16",
            "Data Disk",
            0,
        ),
    ];
    if running {
        v.push(model(
            "http://127.0.0.1:8080#qwen4-35b-a3b",
            "Qwen 4 35B A3B",
            65_536,
        ));
    }
    v
}

fn cloud(app: &mut ConsApp) {
    app.status.provider = "claude".into();
    app.status.model = "opus".into();
    app.models = Load::Ready(vec![
        model("opus", "Claude Opus 5.5", 1_000_000),
        model("sonnet", "Claude Sonnet 5.5", 1_000_000),
    ]);
}

const ANSWER: &str = "Compare what's inside the files instead of their names. **Same hash, same photo**, whatever it is called.\n\n## The steps\n\n- `group_by_size` first, since different sizes can't match.\n- Hash only the groups with two photos or more.\n- Keep the oldest of each group.\n\n```rust\nif let Some(first) = seen.insert(hash, path.clone()) {\n    println!(\"{} = {}\", path.display(), first.display());\n}\n```\n\nSee [the notes on hashing](https://example.com/hash) for photos that were edited.";

fn base() -> ConsApp {
    let mut app = ConsApp::new(None, None, true, util::utc_offset());
    app.status = Status {
        provider: "local".into(),
        mode: String::new(),
        model: "file:/models/qwen4.gguf".into(),
        effort: "high".into(),
        session: String::new(),
        session_id: None,
        routing_profile: "manual".into(),
        route_explanation: String::new(),
        error: None,
    };
    app.providers = vec![
        provider("claude", "Claude Code", false, true),
        provider("codex", "Codex", false, true),
        provider("gemini", "Gemini", false, true),
        provider("local", "Local", true, true),
    ];
    app.models = Load::Ready(local_models(false));
    let now = util::now_ms();
    let day = 86_400_000;
    let metas = [
        (
            "Borrow checker and the arena allocator",
            "claude",
            40 * 60_000,
        ),
        ("Packing list for Lisbon in March", "local", 3 * 3_600_000),
        ("Photos I saved twice", "claude", day + 3_600_000),
        ("Regex for invoice numbers", "codex", 2 * day),
        ("Notes for Monday's talk", "local", 5 * day),
        ("Backup script for the NAS", "claude", 12 * day),
        ("Questions about the lease", "claude", 40 * day),
        ("Summary of the grid report", "gemini", 41 * day),
    ];
    app.sessions = Load::Ready(
        metas
            .iter()
            .enumerate()
            .map(|(i, (t, p, ago))| SessionMeta {
                id: format!("s{i}"),
                title: (*t).into(),
                updated_ms: now - ago,
                provider: Some((*p).into()),
            })
            .collect(),
    );
    app.agents = Load::Ready(agents(now));
    app.focus_composer = false;
    app.local.confirmed = true;
    app
}

/// A model another program serves, as the backend describes it.
fn served(base: &str, program: &str, name: &str) -> ModelInfo {
    ModelInfo {
        description: Some(format!("{program} at {base} · General profile")),
        ..model(&format!("http://{base}#{name}"), name, 32_768)
    }
}

/// The first screen on a computer with Ollama, LM Studio and a GGUF file.
fn choosing(app: &mut ConsApp) {
    let mut file = local_file(
        "file:/models/gemma.gguf",
        "Gemma 4 12B",
        "",
        "Q4_K_M",
        "Home",
        32_768,
    );
    file.local.as_mut().unwrap().runtime = "llama-server".into();
    app.models = Load::Ready(vec![
        model("auto", "Automatic", 32_768),
        served("127.0.0.1:11434", "Ollama", "qwen3:8b"),
        served("127.0.0.1:11434", "Ollama", "gpt-oss:20b"),
        served("127.0.0.1:1234", "LM Studio", "mistral-small"),
        file,
    ]);
    app.status.model = "auto".into();
    app.local.confirmed = false;
}

fn agents(now: u64) -> Vec<AgentInfo> {
    let a = |id: &str,
             kind: &str,
             name: &str,
             status: &str,
             cwd: &str,
             parent: Option<&str>,
             mins: u64,
             can_type: bool| AgentInfo {
        id: id.into(),
        kind: kind.into(),
        name: name.into(),
        status: status.into(),
        cwd: cwd.into(),
        pid: Some(1000),
        session_id: Some(id.into()),
        parent_id: parent.map(Into::into),
        model: Some(if kind == "claude" {
            "claude-opus-5-5".into()
        } else {
            "gpt-5.5-codex".into()
        }),
        started_ms: Some(now - mins * 60_000),
        updated_ms: Some(now - mins * 20_000),
        terminal: Some(format!("{name} tab")),
        inbox: kind == "claude",
        can_type,
        codex_thread: kind == "codex",
        has_transcript: true,
    };
    let home = std::env::var("HOME").unwrap_or_default();
    vec![
        a(
            "c1",
            "claude",
            "photo duplicates",
            "busy",
            &format!("{home}/photos"),
            None,
            52,
            false,
        ),
        a(
            "c1a",
            "claude",
            "thumbnail cache",
            "busy",
            &format!("{home}/photos/cache"),
            Some("c1"),
            30,
            false,
        ),
        a(
            "x1",
            "codex",
            "invoice parser",
            "waiting",
            "/srv/work/parser",
            None,
            95,
            true,
        ),
        a(
            "x1a",
            "codex",
            "unit tests",
            "done",
            "/srv/work/parser",
            Some("x1"),
            60,
            true,
        ),
        a(
            "c2",
            "claude",
            "docs cleanup",
            "idle",
            &format!("{home}/docs"),
            None,
            240,
            false,
        ),
    ]
}

fn conversation(app: &mut ConsApp) {
    app.current_id = "s2".into();
    app.entries = vec![
        Entry::User { content: "How do I find photos I saved twice?".into(), display: "How do I find photos I saved twice?".into(), attachments: vec![] },
        Entry::Assistant { math: None, stats: None, preview: String::new(), local: true, content: ANSWER.into(), thinking: Some("Names and dates can differ between copies, so they are no use here.\nThe contents are the same, and comparing sizes first saves reading most files.".into()) },
        Entry::User {
            content: "And when the reply is cut off?".into(),
            display: "And when the reply is cut off?".into(),
            attachments: vec![StoredAttachment { kind: "image".into(), name: "trace.png".into(), mime: Some("image/png".into()), size_bytes: 1000 }],
        },
        Entry::Assistant { math: None, stats: None, preview: String::new(), local: true, content: format!("The partial answer is kept and saved, marked as cut off, so nothing written is lost.{INTERRUPTED}the provider closed the stream"), thinking: None },
    ];
    app.open_reasoning = vec![1];
}

/// The same chat answered by a model in Ollama, with its numbers open.
fn answered(app: &mut ConsApp) {
    conversation(app);
    app.models = Load::Ready(vec![
        model("auto", "Automatic", 32_768),
        served("127.0.0.1:11434", "Ollama", "qwen3:8b"),
    ]);
    app.status.model = "http://127.0.0.1:11434#qwen3:8b".into();
    app.entries.truncate(2);
    if let Entry::Assistant { stats, .. } = &mut app.entries[1] {
        *stats = Some(Box::new(TurnStats {
            elapsed_ms: 9_400,
            first_text_ms: Some(2_100),
            request_ms: Some(9_100),
            decode_tenths: Some(412),
            steps: 1,
            window: Some(32_768),
            prompt: Some(612),
            output: Some(288),
            reasoning: Some(74),
            ..Default::default()
        }));
    }
    app.open_reasoning.clear();
    app.open_details = vec![1];
}

fn in_progress(app: &mut ConsApp) {
    app.entries = vec![Entry::User {
        content: "Compare the two meter readings.".into(),
        display: "Compare the two meter readings.".into(),
        attachments: vec![],
    }];
    app.stream = Some(Stream {
        request_id: "r".into(),
        text: String::new(),
        thinking: String::new(),
        run: Default::default(),
        stop_timed_out: false,
        cancel: CancellationToken::new(),
        outcome: None,
        user_index: 0,
        draft: String::new(),
        attachments: vec![],
    });
}

fn reading_document(app: &mut ConsApp) {
    use LocalActivity::*;
    in_progress(app);
    app.show_context = true;
    let id = "file:long:/models/qwen4.gguf";
    app.status.model = id.into();
    app.models = Load::Ready(vec![qwen4(id, 1_048_576)]);
    let run = &mut app.stream.as_mut().unwrap().run;
    for event in [
        Ready {
            model_id: id.into(),
            profile: "Qwen 4",
            window: 1_024_000,
            reported: Some(1_024_000),
        },
        Accelerator {
            summary: "AMD Navi 12 (BC-160 class) · 17 routed layers · 7.3 GiB\nWorker total · 684532 dispatches · 0 weight evictions".into(),
        },
        Generating {
            window: 1_024_000,
            output_limit: 23_905,
        },
        Prefill {
            processed: 280_576,
            total: 1_000_095,
        },
    ] {
        run.observe(&mut app.context, event);
    }
}

struct Shot {
    name: &'static str,
    size: (f32, f32),
    setup: fn(&mut ConsApp),
    /// After the first frame: clicks, keys.
    act: fn(&mut Headless<ConsApp>),
}

fn none(_: &mut Headless<ConsApp>) {}

pub fn shots(dir: &Path, scale: f32) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let shots: Vec<Shot> = vec![
        Shot {
            name: "chat-empty",
            size: (880.0, 560.0),
            setup: |_| {},
            act: none,
        },
        Shot {
            name: "chat-empty-large",
            size: (1440.0, 900.0),
            setup: |app| {
                app.models = Load::Ready(local_models(true));
                app.status.model = "http://127.0.0.1:8080#qwen4-35b-a3b".into();
            },
            act: none,
        },
        Shot {
            name: "chat-choose",
            size: (1180.0, 800.0),
            setup: choosing,
            act: none,
        },
        Shot {
            name: "chat-nothing-yet",
            size: (1180.0, 800.0),
            setup: |app| {
                app.models = Load::Ready(vec![model("auto", "Automatic", 0)]);
                app.status.model = "auto".into();
                app.local.confirmed = false;
            },
            act: none,
        },
        Shot {
            name: "chat-cloud",
            size: (1180.0, 800.0),
            setup: cloud,
            act: none,
        },
        Shot {
            name: "chat-conversation",
            size: (1180.0, 800.0),
            setup: conversation,
            act: none,
        },
        Shot {
            name: "chat-answered",
            size: (1180.0, 800.0),
            setup: answered,
            act: none,
        },
        Shot {
            name: "chat-conversation-small",
            size: (880.0, 560.0),
            setup: conversation,
            act: none,
        },
        Shot {
            name: "chat-thinking",
            size: (1180.0, 800.0),
            setup: |app| {
                in_progress(app);
                let s = app.stream.as_mut().unwrap();
                s.thinking = "Reading both files.\nThe second reading covers a longer month, which explains most of the difference.".into();
                s.run.phase = "Thinking";
            },
            act: none,
        },
        Shot {
            name: "chat-document",
            size: (880.0, 560.0),
            setup: reading_document,
            act: none,
        },
        Shot {
            name: "chat-compacting",
            size: (880.0, 560.0),
            setup: |app| {
                use LocalActivity::*;
                in_progress(app);
                app.show_context = true;
                app.tools = true;
                app.customized = true;
                app.study = true;
                let run = &mut app.stream.as_mut().unwrap().run;
                for event in [
                    Ready {
                        model_id: app.status.model.clone(),
                        profile: "Qwen 4",
                        window: 65_536,
                        reported: Some(65_536),
                    },
                    Preflight { window: 65_536 },
                    Measured { prompt: 63_097 },
                    Compacting {
                        before_bytes: 191_024,
                    },
                ] {
                    run.observe(&mut app.context, event);
                }
            },
            act: none,
        },
        Shot {
            name: "chat-draft-small",
            size: (880.0, 560.0),
            setup: |app| {
                conversation(app);
                app.show_context = true;
                if let Load::Ready(ms) = &mut app.models {
                    ms[1].name = "Qwen 4 35B A3B · Q4_K_M-Q8 · A long model label from the catalog · 3 split shards".into();
                }
                app.draft = "Line of a multiline draft\n".repeat(8);
                app.attachments = (1..=12)
                    .map(|i| Attachment {
                        name: format!("log-{i} from the first meter reading taken yesterday.txt"),
                        kind: "text".into(),
                        mime: "text/plain".into(),
                        size: 0,
                        data: String::new(),
                    })
                    .collect();
            },
            act: none,
        },
        Shot {
            name: "chat-not-sent",
            size: (1180.0, 800.0),
            setup: |app| {
                app.entries = vec![Entry::Wrong {
                    title: "Not sent.".into(),
                    detail: "the local engine did not answer: connection refused".into(),
                    retry: true,
                }];
                app.draft = "Compare the two meter readings.".into();
                app.attachments = vec![Attachment {
                    kind: "text".into(),
                    name: "run-a.log".into(),
                    mime: "text/plain".into(),
                    size: 2000,
                    data: String::new(),
                }];
            },
            act: none,
        },
        Shot {
            name: "chat-model-menu",
            size: (1180.0, 800.0),
            setup: conversation,
            act: |h| {
                // Open the model picker from the keyboard, as a person would.
                h.send(Msg::OpenMenu(
                    MenuKind::Model,
                    Rect::new(470.0, 724.0, 110.0, 32.0),
                ));
                h.key(
                    WindowId::MAIN,
                    KeyEvent {
                        key: Key::Down,
                        text: None,
                        mods: Modifiers::default(),
                        repeat: false,
                    },
                );
            },
        },
        Shot {
            name: "chat-search-none",
            size: (880.0, 560.0),
            setup: |app| {
                app.search = "tokenizer".into();
            },
            act: none,
        },
        Shot {
            name: "chat-loading",
            size: (880.0, 560.0),
            setup: |app| {
                app.sessions = Load::Waiting;
                app.models = Load::Waiting;
                app.status.model = String::new();
            },
            act: none,
        },
        Shot {
            name: "chat-sessions-wrong",
            size: (880.0, 560.0),
            setup: |app| {
                app.sessions =
                    Load::Wrong("sessions.json: expected value at line 1 column 1".into());
                app.health = Some(SessionStoreHealth {
                    path: String::new(),
                    backup_path: String::new(),
                    backup_available: true,
                });
            },
            act: none,
        },
        Shot {
            name: "chat-local",
            size: (1180.0, 800.0),
            setup: |_| {},
            act: none,
        },
        Shot {
            name: "chat-deleted",
            size: (880.0, 560.0),
            setup: |app| {
                conversation(app);
                app.deleted = Some(Deleted {
                    title: "Old notes on the router".into(),
                    undo: None,
                    serial: 1,
                });
            },
            act: none,
        },
        Shot {
            name: "agents-none-picked",
            size: (1180.0, 800.0),
            setup: |app| {
                app.place = Place::Agents;
            },
            act: none,
        },
        Shot {
            name: "agents-activity",
            size: (1180.0, 800.0),
            setup: |app| {
                app.place = Place::Agents;
                app.agent = Some("c1".into());
                app.agent_route = "inbox".into();
                let e = |kind: &str, text: &str, name: Option<&str>, error: bool| FeedEvent {
                    kind: kind.into(),
                    text: text.into(),
                    name: name.map(Into::into),
                    error,
                    at: None,
                };
                app.feed = Load::Ready(vec![
                    e("user", "List the photos that are saved twice.", None, false),
                    e(
                        "thinking",
                        "Copies can have other names, so I compare sizes first and then contents.",
                        None,
                        false,
                    ),
                    e("tool", "rg -n \"fn hash\" src", Some("Bash"), false),
                    e(
                        "tool_result",
                        "src/files.rs:41:pub fn hash(path: &Path) -> io::Result<[u8; 32]> {",
                        None,
                        false,
                    ),
                    e("tool", "cargo test", Some("Bash"), false),
                    e(
                        "tool_result",
                        "error[E0599]: no method named `by_size` found",
                        None,
                        true,
                    ),
                    e(
                        "assistant",
                        "Found **31 photos** saved twice. The list is in `duplicates.txt`, and nothing was deleted.",
                        None,
                        false,
                    ),
                ]);
            },
            act: none,
        },
        Shot {
            name: "agents-terminal",
            size: (1180.0, 800.0),
            setup: |app| {
                app.place = Place::Agents;
                app.agent = Some("x1".into());
                app.agent_route = "codex".into();
                app.agent_tab = AgentTab::Terminal;
                app.screen = Load::Ready("╭──────────────────────────────────────────────╮\n│ >_ OpenAI Codex                              │\n╰──────────────────────────────────────────────╯\n\n› Tile the matmul for the 5060 Ti\n\n• Edited kernels/matmul.rs (+48 -12)\n\n  Allow running cargo bench? [y/n]".into());
            },
            act: none,
        },
        // A surge: a prompt sent on the empty chat, and an agent picked.
        Shot {
            name: "chat-surge",
            size: (1440.0, 900.0),
            setup: |app| {
                app.models = Load::Ready(local_models(true));
                app.status.model = "http://127.0.0.1:8080#qwen4-35b-a3b".into();
            },
            act: |hl| {
                let field = hl.app().field.clone();
                field.borrow_mut().surge();
                field.borrow_mut().warm(30);
            },
        },
        Shot {
            name: "agents-surge",
            size: (1180.0, 800.0),
            setup: |app| app.place = Place::Agents,
            act: |hl| {
                hl.send(Msg::SelectAgent("x1".into()));
                hl.settle();
                hl.app().field.clone().borrow_mut().warm(40);
            },
        },
        Shot {
            name: "agents-small",
            size: (880.0, 560.0),
            setup: |app| {
                app.place = Place::Agents;
                app.agent = Some("x1".into());
                app.agent_route = "codex".into();
                app.feed = Load::Ready(vec![FeedEvent {
                    kind: "assistant".into(),
                    text: "Waiting for approval to run the benchmark.".into(),
                    name: None,
                    error: false,
                    at: None,
                }]);
            },
            act: none,
        },
    ];
    for s in shots {
        let mut app = base();
        (s.setup)(&mut app);
        let (w, h) = s.size;
        let field = app.field.clone();
        let opts = WindowOptions::new("Consilium").size(w, h);
        let mut hl = Headless::new(app, opts, scale);
        field.borrow_mut().warm(600);
        hl.send(Msg::Ignore);
        (s.act)(&mut hl);
        hl.settle();
        // The settled layout can move a veil from where the warm frames
        // laid it (the ledger follows the iris placed in the first paint):
        // one more frame with this paint's veils, then the picture.
        field.borrow_mut().warm(1);
        hl.send(Msg::Ignore);
        hl.settle();
        let path = dir.join(format!("{}.png", s.name));
        hl.save_png(WindowId::MAIN, &path)?;
        println!("{}", path.display());
        if s.name == "agents-activity" {
            hl.send(Msg::ToggleReasoning(1));
            hl.settle();
            hl.save_png(WindowId::MAIN, dir.join("agents-thought.png"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app: ConsApp) -> Headless<ConsApp> {
        Headless::new(
            app,
            WindowOptions::new("Consilium").size(1180.0, 800.0),
            1.0,
        )
    }

    fn press(h: &mut Headless<ConsApp>, key: Key, mods: Modifiers) {
        h.key(
            WindowId::MAIN,
            KeyEvent {
                key,
                text: None,
                mods,
                repeat: false,
            },
        );
    }

    #[test]
    fn local_picker_groups_names_but_routes_distinct_releases_modes_and_files() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let first = "file:/a/v2.0/body.gguf";
        let copy = "file:/b/v2.0/body.gguf";
        let doc = "file:long:/a/v2.0/body.gguf";
        let other = "file:/a/v1.4/body.gguf";
        let basalt = "file:/a/v2.0/body.basalt";
        app.status.model = first.into();
        app.models = Load::Ready(vec![
            qwen4(first, 65_536),
            local_file(copy, "Qwen4 35B A3B", "v2.0", "Q4_K_M", "Data Disk", 65_536),
            qwen4(doc, 1_048_576),
            local_file(
                other,
                "Qwen4 35B A3B",
                "v1.4",
                "Q4_K_M",
                "Data Disk",
                65_536,
            ),
            local_file(basalt, "Qwen4 35B A3B", "v2.0", "NVFP4", "Home", 0),
        ]);
        let limits = items(&app, Field::Context);
        assert_eq!(limits.len(), 2);
        assert!(limits[1].current);
        assert!(
            matches!(&limits[0].msg,Some(Msg::PickModel(id)) if id=="file:ctx:4096:/a/v2.0/body.gguf")
        );
        assert_eq!(items(&app, Field::Model).len(), 1);
        assert_eq!(
            items(&app, Field::Quant).len(),
            1,
            "never mix Basalt into the Frost picker"
        );
        assert!(
            app.initial_model(crate::app::Engine::Basalt).is_none(),
            "blocked file is not a fallback"
        );
        for (field, expected) in [
            (Field::Release, other),
            (Field::Mode, doc),
            (Field::File, copy),
        ] {
            let choices = items(&app, field);
            assert_eq!(choices.len(), 2, "{field:?}");
            assert!(choices[0].current);
            assert!(matches!(&choices[1].msg, Some(Msg::PickModel(id)) if id == expected));
        }
        app.status.model = basalt.into();
        app.draft = "Keep the draft".into();
        let mut h = window(app);
        h.send(Msg::Send);
        assert!(h.app().stream.is_none());
        assert_eq!(h.app().draft, "Keep the draft");
    }

    #[test]
    fn same_store_copies_and_changed_windows_keep_exact_identity() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let mut first = qwen4("file:/a/same.gguf", 65_536);
        let d = first.local.as_mut().unwrap();
        d.requested = 4096;
        first.id = d.contexts[0].id.clone();
        first.context_window = Some(4096);
        app.status.model = first.id.clone();
        app.models = Load::Ready(vec![
            first,
            qwen4("file:/b/same.gguf", 65_536),
            qwen4("file:long:/a/same.gguf", 1_048_576),
        ]);
        let copies = items(&app, Field::File);
        assert_eq!(copies.len(), 2);
        assert_ne!(copies[0].label, copies[1].label);
        assert!(copies[0].current);
        assert!(
            matches!(&copies[1].msg,Some(Msg::PickModel(id)) if id=="file:ctx:4096:/b/same.gguf")
        );
        assert!(items(&app, Field::Context)[0].current);
        assert_eq!(items(&app, Field::Mode).len(), 2);
        app.status.model = "file:ctx:16384:/a/same.gguf".into();
        assert!(app.local_issue().unwrap().contains("context unavailable"));
        assert!(!items(&app, Field::Model)[0].current);
        assert!(items(&app, Field::Context).is_empty());
    }

    #[test]
    fn explicit_window_matching_the_default_stays_selected_after_restore() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let mut restored = qwen4("file:/a/same.gguf", 65_536);
        restored.id = "file:ctx:65536:/a/same.gguf".into();
        app.status.model = restored.id.clone();
        app.models = Load::Ready(vec![restored]);
        assert_eq!(app.custom_window(), Some(65_536));
        let choices = items(&app, Field::Context);
        assert_eq!(choices.iter().filter(|c| c.current).count(), 1);
        assert!(choices.last().unwrap().current);
    }

    #[test]
    fn saved_options_explain_a_missing_engine_without_selecting_a_different_package() {
        let mut app = base();
        let mut held = qwen4("file:/a/drive:one/body.gguf", 0);
        held.description = Some("Draconitic is unavailable.".into());
        app.models = Load::Ready(vec![qwen4("file:/b/body.gguf", 65_536), held]);
        app.draft = "Keep me".into();
        for mode in ["ctx:4096", "long"] {
            app.status.model = format!("file:{mode}:/a/drive:one/body.gguf");
            assert!(app.model().is_none());
            assert!(!app.supports_tools());
            assert_eq!(app.model_label(), "Qwen4 35B A3B");
            assert_eq!(app.local_issue(), Some("Draconitic is unavailable."));
        }
        app.status.model = "file:ctx:4096:/c/body.gguf".into();
        assert_eq!(app.model_label(), "Unavailable");
        assert!(app.local_issue().unwrap().contains("Check the drive"));
        assert_eq!(app.draft, "Keep me");
    }

    #[test]
    fn single_package_previews_show_download_size_and_fixed_window() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let mut flash = local_file(
            "file:/flash.gguf",
            "Mistral 5 Flash 422B",
            "",
            "MXFP4_MOE",
            "Home",
            2048,
        );
        let d = flash.local.as_mut().unwrap();
        d.edition = "Unbound".into();
        d.bytes = 233_300_000_000;
        d.parts = 6;
        d.contexts.push(ContextChoice {
            tokens: 2048,
            id: flash.id.clone(),
        });
        app.status.model.clone_from(&flash.id);
        app.models = Load::Ready(vec![flash]);
        let choices = items(&app, Field::Model);
        assert_eq!(choices.len(), 1);
        let detail = choices[0].detail.as_deref().unwrap();
        assert!(detail.contains("Unbound") && detail.contains("6 files · 233.3 GB · 2,048 tokens"));

        let mut h = window(app);
        let id = start(&mut h);
        h.send(Msg::Events(vec![activity(&id, LocalActivity::Starting)]));
        assert!(visible(&mut h, "First load can take minutes"));
        h.send(Msg::Stop(id));
        assert!(!visible(&mut h, "First load can take minutes"));
    }

    #[test]
    fn incompatible_tool_choice_requires_explicit_recovery() {
        let mut app = base();
        let mut nano = local_file(
            "file:/nano.gguf",
            "Mistral 5 Nano 95B",
            "",
            "MXFP4_MOE",
            "Home",
            2048,
        );
        nano.local.as_mut().unwrap().tools = false;
        app.status.model = nano.id.clone();
        app.models = Load::Ready(vec![nano]);
        app.tools = true;
        app.draft = "Keep this question".into();
        let mut h = window(app);
        h.send(Msg::Send);
        assert!(h.app().stream.is_none());
        assert_eq!(h.app().draft, "Keep this question");
        assert!(
            h.app()
                .local_issue()
                .unwrap()
                .contains("Choose Chat access")
        );
        h.send(Msg::Local(crate::app::LocalMsg::Access(AccessMode::Chat)));
        h.send(Msg::Local(crate::app::LocalMsg::Access(
            AccessMode::WorkspaceAuto,
        )));
        assert!(!h.app().tools && h.app().local_issue().is_none());
        h.send(Msg::Send);
        assert!(h.app().stream.is_some());
    }

    #[test]
    fn explicit_window_follows_an_engine_switch_only_if_available() {
        use crate::app::Engine;
        let mut app = base();
        let mut old = qwen4("file:/a/body.gguf", 65_536);
        old.id = old.local.as_ref().unwrap().contexts[0].id.clone();
        old.local.as_mut().unwrap().requested = 4096;
        old.context_window = Some(4096);
        let mut other = qwen4("file:/b/body.basalt", 65_536);
        other.local.as_mut().unwrap().runtime = "Basalt".into();
        app.status.model = old.id.clone();
        app.models = Load::Ready(vec![old, other.clone()]);
        let m = app.initial_model(Engine::Basalt).unwrap();
        assert_eq!(app.local_target(m), "file:ctx:4096:/b/body.basalt");
        other.local.as_mut().unwrap().contexts.remove(0);
        assert_eq!(app.local_target(&other), other.id);
    }

    #[test]
    fn family_selection_preserves_a_search_without_borrowing_the_previous_quant() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let current = local_file("file:/a.gguf", "Qwen3 8B", "", "Q8_0", "Home", 8192);
        let second = local_file("file:/b.gguf", "Other model", "", "Q4_K_M", "Home", 8192);
        let third = local_file("file:/c.gguf", "Other model", "", "Q8_0", "Home", 8192);
        app.status.model = current.id.clone();
        app.models = Load::Ready(vec![current, second, third]);
        let target = |app: &ConsApp| {
            let row = items(app, Field::Model)
                .into_iter()
                .find(|r| r.label == "Other model")
                .unwrap();
            let Some(Msg::PickModel(id)) = row.msg else {
                panic!("missing selection");
            };
            id
        };
        assert_eq!(target(&app), "file:/b.gguf");
        app.local.query = "other q8".into();
        assert_eq!(target(&app), "file:/c.gguf");
        app.local.query.clear();
        app.status.model = "file:/c.gguf".into();
        assert_eq!(target(&app), app.status.model);
    }

    #[test]
    fn a_second_copy_does_not_override_quantization_or_a_chosen_source() {
        use crate::views::catalog::{Field, items};
        let mut app = base();
        let mut q = qwen4("file:/q.basalt", 65536);
        q.local.as_mut().unwrap().runtime = "Basalt".into();
        let pack = |name: &str, family, format, source| {
            let mut m = local_file(name, family, "v1", format, source, 65536);
            m.local.as_mut().unwrap().runtime = "Basalt".into();
            m
        };
        let ink = "Inkling 2 Mini";
        let muse = "Muse Glimmer 1.5 30B";
        let cache = "Home";
        let archive = "Data Disk";
        let disk = pack("file:/ink.basalt", ink, "NVFP4 + Q8", archive);
        let cached = pack("file:/ssd/ink.basalt", ink, "NVFP4 + Q8", cache);
        let low = pack("file:/g.basalt", muse, "STQ 2.50 bpw", archive);
        let high = pack("file:/g3.basalt", muse, "STQ 3.00 bpw", archive);
        let fast = pack("file:/ssd/g3.basalt", muse, "STQ 3.00 bpw", cache);
        app.status.model = q.id.clone();
        app.models = Load::Ready(vec![
            q,
            cached.clone(),
            disk.clone(),
            low.clone(),
            fast.clone(),
            high.clone(),
        ]);
        let picks = |app: &ConsApp, field, id: &str| {
            items(app, field)
                .iter()
                .any(|r| matches!(&r.msg, Some(Msg::PickModel(m)) if m == id))
        };
        let menu = items(&app, Field::Model);
        let description = |family: &str| {
            menu.iter()
                .find(|row| row.label == family)
                .unwrap()
                .detail
                .as_deref()
                .unwrap()
        };
        assert!(description(ink).contains("2 sources"));
        assert!(description(muse).contains("2 formats"));
        assert!(picks(&app, Field::Model, &cached.id));
        assert!(picks(&app, Field::Model, &low.id));
        app.status.model = low.id;
        assert!(picks(&app, Field::Quant, &fast.id));
        app.status.model = high.id.clone();
        assert!(picks(&app, Field::Quant, &high.id));
        assert!(picks(&app, Field::File, &fast.id));
        assert!(picks(&app, Field::File, &high.id));
    }

    #[test]
    fn engine_choice_keeps_the_family_across_differently_named_releases() {
        use crate::app::Engine;
        let mut app = base();
        let mut baseline = qwen4("file:/qwen.basalt", 65536);
        baseline.local.as_mut().unwrap().runtime = "Basalt".into();
        let family = "Mistral 5 Nano 95B";
        let frost = local_file("file:/nano.gguf", family, "", "IQ2_M", "Home", 16384);
        let mut disk = local_file(
            "file:/disk/nano.basalt",
            family,
            "v1",
            "MXFP4",
            "Data Disk",
            16384,
        );
        let mut cache = local_file(
            "file:/ssd/nano.basalt",
            family,
            "v1",
            "MXFP4",
            "Home",
            16384,
        );
        for m in [&mut disk, &mut cache] {
            m.local.as_mut().unwrap().runtime = "Basalt".into();
        }
        app.status.model = frost.id.clone();
        app.models = Load::Ready(vec![baseline, frost.clone(), cache.clone(), disk.clone()]);
        assert_eq!(app.initial_model(Engine::Basalt).unwrap().id, cache.id);
        app.status.model = disk.id.clone();
        assert_eq!(app.initial_model(Engine::Basalt).unwrap().id, disk.id);
        assert_eq!(app.initial_model(Engine::Frost).unwrap().id, frost.id);
    }

    #[test]
    fn engine_choice_keeps_the_release_and_window_but_never_grants_host_access() {
        use crate::app::{Engine, LocalMsg};
        use crate::backend::AccessMode;
        let mut app = base();
        let frost = qwen4("file:long:/a/v2.0/body.gguf", 1_048_576);
        let mut standard = qwen4("file:/b/v2.0/body.basalt", 65_536);
        let mut docs = qwen4("file:long:/b/v2.0/body.basalt", 1_048_576);
        for m in [&mut standard, &mut docs] {
            m.local.as_mut().unwrap().runtime = "Basalt".into();
        }
        app.status.model = frost.id.clone();
        app.models = Load::Ready(vec![standard, frost, docs.clone()]);
        assert_eq!(app.initial_model(Engine::Basalt).unwrap().id, docs.id);
        assert_eq!(
            app.initial_model(Engine::Frost).unwrap().id,
            app.status.model
        );
        let mut h = window(app);
        h.send(Msg::Local(LocalMsg::ConfirmHost(AccessMode::FullPc)));
        assert_eq!(h.app().local.access.settings().mode, AccessMode::Chat);
        h.send(Msg::Local(LocalMsg::Access(AccessMode::PcReview)));
        assert_eq!(h.app().local.warning, Some(AccessMode::PcReview));
        h.send(Msg::Local(LocalMsg::ConfirmHost(AccessMode::FullPc)));
        assert_eq!(h.app().local.access.settings().mode, AccessMode::Chat);
        h.send(Msg::Local(LocalMsg::ConfirmHost(AccessMode::PcReview)));
        assert_eq!(h.app().local.access.settings().mode, AccessMode::PcReview);
        h.send(Msg::NewChat);
        assert_eq!(h.app().local.access.settings().mode, AccessMode::Chat);
        assert!(!h.app().tools);
    }

    #[test]
    fn long_local_names_leave_effort_clickable() {
        for width in [880.0, 1180.0] {
            let mut app = base();
            app.status.effort = "xhigh".into();
            app.models = Load::Ready(vec![model(
                &app.status.model,
                &"wide-name-".repeat(12),
                65536,
            )]);
            let mut h = Headless::new(app, WindowOptions::new("Consilium").size(width, 560.0), 1.0);
            h.settle();
            click(&mut h, "Effort");
            assert!(matches!(h.app().menu, Some((MenuKind::Effort, _, _))));
        }
    }

    #[test]
    fn first_draft_keeps_focus_when_local_controls_arrive() {
        let mut app = base();
        app.models = Load::Waiting;
        app.focus_composer = true;
        let mut h = window(app);
        h.settle();
        h.type_text(WindowId::MAIN, "Before ");
        assert_eq!(h.app().draft, "Before ");
        h.send(Msg::LocalModels(local_models(false)));
        h.settle();
        h.type_text(WindowId::MAIN, "after");
        assert!(matches!(h.app().models, Load::Ready(_)));
        assert_eq!(h.app().draft, "Before after");
    }

    #[test]
    fn drafts_grow_on_trailing_newlines_and_wrap_then_shrink_after_send() {
        for (width, height) in [(1180.0, 800.0), (880.0, 560.0)] {
            let mut h = Headless::new(
                base(),
                WindowOptions::new("Consilium").size(width, height),
                1.0,
            );
            h.settle();
            let input = |h: &mut Headless<ConsApp>| {
                let tree = h.access_tree(WindowId::MAIN).unwrap();
                let send = tree
                    .nodes
                    .values()
                    .find(|n| n.access.name == "Send" || n.access.name == "Stop")
                    .unwrap()
                    .bounds;
                assert!(send.y + send.h <= height && send.x + send.w <= width);
                tree.nodes
                    .values()
                    .find(|n| n.access.text.as_ref().is_some_and(|t| t.multiline))
                    .unwrap()
                    .bounds
                    .h
            };
            let one = input(&mut h);
            h.send(Msg::Draft("First line\n".into()));
            let two = input(&mut h);
            assert!(two > one, "{width} px: {two} vs {one}");
            h.send(Msg::Draft(
                "Test that the composer wraps a long line. ".repeat(22),
            ));
            let wrapped = input(&mut h);
            assert!(wrapped > two);
            h.send(Msg::Draft("Row\n".repeat(70)));
            let cap = input(&mut h);
            assert!(cap >= wrapped && cap < height * 0.4);
            h.send(Msg::Draft("Test".into()));
            assert_eq!(input(&mut h), one);
            h.send(Msg::Draft("Row\n".repeat(70)));
            h.send(Msg::Send);
            assert!(h.app().stream.is_some());
            assert_eq!(input(&mut h), one);
        }
    }

    #[test]
    fn enter_sends_and_shift_enter_starts_a_line() {
        let mut app = base();
        app.focus_composer = true;
        let mut h = window(app);
        // The composer takes focus on a zero-delay timer; let it fire.
        h.settle();
        h.type_text(WindowId::MAIN, "hello");
        assert_eq!(h.app().draft, "hello");
        press(
            &mut h,
            Key::Enter,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(h.app().draft, "hello\n");
        press(&mut h, Key::Enter, Modifiers::default());
        let app = h.app();
        assert!(app.draft.is_empty());
        assert!(
            matches!(app.entries.last(), Some(Entry::User { display, .. }) if display == "hello")
        );
        assert!(app.stream.is_some());
    }

    fn click(h: &mut Headless<ConsApp>, name: &str) {
        let tree = h.access_tree(WindowId::MAIN).unwrap();
        let button = tree
            .nodes
            .values()
            .find(|n| n.access.name == name && !n.access.disabled)
            .unwrap_or_else(|| panic!("missing enabled {name}"));
        h.click(WindowId::MAIN, button.bounds.center());
    }

    fn chat(id: &str, event: StreamEvent) -> WindowEvent {
        WindowEvent::Reply(RequestEvent::Chat {
            request_id: id.into(),
            event,
        })
    }

    fn end(h: &Headless<ConsApp>, id: &str, stopped: bool) -> WindowEvent {
        WindowEvent::Reply(RequestEvent::Status(RequestEnd {
            request_id: id.into(),
            status: h.app().status.clone(),
            stopped,
            local: Default::default(),
        }))
    }

    fn start(h: &mut Headless<ConsApp>) -> String {
        h.send(Msg::Draft("Continue.".into()));
        h.send(Msg::Send);
        h.app().stream.as_ref().unwrap().request_id.clone()
    }

    #[test]
    fn transcript_selection_copies_visible_text_and_leaves_the_composer_alone() {
        use wisp::event::{MouseButton, PointerKind};
        use wisp::geom::Point;

        let mut h = window(base());
        let id = start(&mut h);
        let answer = "A **café** $x^2$\n\nNext\n\n```rs\nlet a = 1;\n  a\n```";
        let status = end(&h, &id, false);
        h.send(Msg::Events(vec![
            chat(&id, StreamEvent::Token(answer.into())),
            chat(&id, StreamEvent::Finished),
            status,
        ]));
        h.send(Msg::Draft("draft".into()));
        let w = WindowId::MAIN;
        let tree = h.access_tree(w).unwrap();
        let bounds = |name: &str| {
            tree.nodes
                .values()
                .find(|n| n.access.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .bounds
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let drag = |h: &mut Headless<ConsApp>, from, to| {
            h.pointer(w, PointerKind::Down(MouseButton::Left), from);
            h.pointer(w, PointerKind::Move, to);
            h.pointer(w, PointerKind::Up(MouseButton::Left), to);
            h.send(Msg::Ignore);
            press(h, Key::Char('c'), ctrl);
        };
        let start = |r: Rect| Point::new(r.x + 1.0, r.y + 1.0);
        let end = |r: Rect| Point::new(r.right() - 1.0, r.bottom() - 1.0);
        let first = bounds("A café $x^2$");
        let next = bounds("Next");
        drag(&mut h, end(next), start(first));
        assert_eq!(h.clipboard(), Some("A café $x^2$\n\nNext"));
        let code = bounds("let a = 1;\n  a");
        let second_line = Point::new(code.x + 1.0, code.bottom() - 1.0);
        // The second line begins with spaces, so only selection paints here.
        let indent = |h: &Headless<ConsApp>| {
            let frame = h.pixmap(w).unwrap();
            let y = (code.y + 0.75 * code.h) as usize;
            frame.data[y * frame.width as usize + code.x as usize + 3]
        };
        let before = indent(&h);
        drag(&mut h, second_line, end(code));
        assert_eq!(h.clipboard(), Some("  a"));
        assert_ne!(indent(&h), before);
        click(&mut h, "Copy code");
        assert_eq!(h.clipboard(), Some("let a = 1;\n  a"));
        assert_eq!(indent(&h), before);
        let user = bounds("Continue.");
        drag(&mut h, start(user), end(user));
        assert_eq!(h.clipboard(), Some("Continue."));
        let input = tree
            .nodes
            .values()
            .find(|n| n.access.text.as_ref().is_some_and(|t| t.text == "draft"))
            .unwrap();
        h.click(w, input.bounds.center());
        press(&mut h, Key::Char('a'), ctrl);
        press(&mut h, Key::Char('c'), ctrl);
        assert_eq!(h.clipboard(), Some("draft"));
        click(&mut h, "Copy answer");
        assert_eq!(h.clipboard(), Some(answer));
    }

    #[test]
    fn original_math_answer_is_a_separate_disclosure() {
        let mut h = window(base());
        let id = start(&mut h);
        let mut status = end(&h, &id, false);
        let WindowEvent::Reply(RequestEvent::Status(done)) = &mut status else {
            unreachable!()
        };
        done.local.math = Some(MathCheck {
            status: MathStatus::Verified,
            detail: "Revised once.".into(),
            original: Some("Earlier answer".into()),
        });
        h.send(Msg::Events(vec![
            chat(&id, StreamEvent::Thought("Old reasoning".into())),
            chat(&id, StreamEvent::Token("Checked answer".into())),
            chat(&id, StreamEvent::Finished),
            status,
        ]));
        h.settle();
        assert!(visible(&mut h, "Equation checked"));
        assert!(!visible(&mut h, "Copy original"));
        click(&mut h, "Show original answer");
        click(&mut h, "Copy original");
        assert_eq!(h.clipboard(), Some("Earlier answer"));
        click(&mut h, "Copy answer");
        assert_eq!(h.clipboard(), Some("Checked answer"));
        assert!(matches!(
            h.app().entries.last(),
            Some(Entry::Assistant { thinking: None, .. })
        ));
        assert_eq!(h.app().review_pair(1).unwrap().1, "Checked answer");
        click(&mut h, "Hide original answer");
        assert!(!visible(&mut h, "Copy original"));
    }

    #[test]
    fn drafting_a_review_is_local_editable_and_explicitly_copied() {
        let mut app = base();
        app.draft = "Unsent chat text".into();
        app.agent = Some("x1".into());
        app.agent_route = "codex".into();
        app.agent_draft = "Unsent agent text".into();
        app.entries = vec![
            Entry::Note("Excluded note".into()),
            Entry::User {
                display: "Is this result correct?".into(),
                content: "Is this result correct? Excluded file body".into(),
                attachments: vec![StoredAttachment {
                    kind: "text".into(),
                    name: "Excluded.txt".into(),
                    size_bytes: 13,
                    mime: None,
                }],
            },
            Entry::Assistant {
                math: None,
                stats: None,
                preview: String::new(),
                local: true,
                content: "The **result** is [four](https://example.invalid/Excluded).".into(),
                thinking: Some("Excluded tool preview".into()),
            },
        ];
        let mut h = window(app);
        h.settle();
        h.send(Msg::DraftReview("other chat".into(), 2));
        assert!(h.app().review.is_none());
        click(&mut h, "Draft review");
        let brief = h.app().review.clone().unwrap();
        assert!(brief.contains("> Is this result correct?"));
        assert!(brief.contains("> The result is four."));
        assert!(!brief.contains("Excluded") && !brief.contains("Unsent"));
        assert!(h.clipboard().is_none());
        let tree = h.access_tree(WindowId::MAIN).unwrap();
        let editor = tree
            .nodes
            .values()
            .find(|n| n.access.text.as_ref().is_some_and(|t| t.text == brief))
            .unwrap();
        h.click(WindowId::MAIN, editor.bounds.center());
        press(&mut h, Key::Enter, Modifiers::default());
        h.type_text(WindowId::MAIN, "Verify");
        let edited = h.app().review.clone().unwrap();
        assert!(edited.contains("Verify"));
        h.send(Msg::Send);
        h.send(Msg::Dropped(wisp::event::DragData::Text(
            "Stray drop".into(),
        )));
        h.send(Msg::NewChat);
        h.send(Msg::DraftReview(h.app().current_id.clone(), 2));
        assert_eq!(h.app().entries.len(), 3);
        assert!(h.app().stream.is_none() && h.clipboard().is_none());
        click(&mut h, "Copy brief");
        assert_eq!(h.clipboard(), Some(edited.as_str()));
        h.send(Msg::Place(Place::Agents));
        h.send(Msg::Agents(Vec::new()));
        h.send(Msg::Place(Place::Chat));
        assert_eq!(h.app().review.as_ref(), Some(&edited));
        assert_eq!(h.app().agent_draft, "Unsent agent text");
        assert_eq!(h.app().agent.as_deref(), Some("x1"));
        click(&mut h, "Discard draft");
        assert!(h.app().review.is_none());
        assert_eq!(h.app().draft, "Unsent chat text");
    }

    #[test]
    fn review_stays_unaddressed_when_the_owner_switches_agents() {
        let mut app = base();
        conversation(&mut app);
        let mut h = window(app);
        h.send(Msg::DraftReview("s2".into(), 1));
        let original = h.app().review.clone().unwrap();
        assert!(h.app().agent.is_none());
        assert!(!original.contains("cut off"));
        assert!(h.clipboard().is_none());
        click(&mut h, "Copy brief");
        h.send(Msg::Place(Place::Agents));
        for id in ["x1", "c1"] {
            h.send(Msg::SelectAgent(id.into()));
            assert!(h.app().agent_draft.is_empty());
            assert_eq!(h.app().review.as_ref(), Some(&original));
        }
        // Only a deliberate paste reaches the simulated recipient's input.
        let tree = h.access_tree(WindowId::MAIN).unwrap();
        let input = tree
            .nodes
            .values()
            .find(|n| {
                n.access
                    .text
                    .as_ref()
                    .is_some_and(|t| t.placeholder == "Message photo duplicates")
            })
            .unwrap();
        h.click(WindowId::MAIN, input.bounds.center());
        press(
            &mut h,
            Key::Char('v'),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(h.app().agent_draft, original);
        assert!(h.app().agent_notice.is_none());
    }

    #[test]
    fn reviews_require_a_complete_local_answer_and_a_visible_request() {
        let mut app = base();
        conversation(&mut app);
        assert!(app.review_pair(3).is_none());
        assert!(app.review_pair(1).is_some());
        if let Entry::Assistant { local, .. } = &mut app.entries[1] {
            *local = false;
        }
        assert!(app.review_pair(1).is_none());
        conversation(&mut app);
        cloud(&mut app);
        assert!(app.review_pair(1).is_none());
        app.status.provider = "local".into();
        if let Entry::User { display, .. } = &mut app.entries[0] {
            display.clear();
        }
        assert!(app.review_pair(1).is_none());
    }

    #[test]
    fn stop_releases_the_composer_when_only_status_arrives() {
        let mut app = base();
        let file = Attachment {
            name: "note.txt".into(),
            kind: "text".into(),
            mime: "text/plain".into(),
            data: "test".into(),
            size: 4,
        };
        app.attachments.push(file.clone());
        app.tools = true;
        let mut h = window(app);
        let a = start(&mut h);
        press(&mut h, Key::Escape, Modifiers::default());
        let stream = h.app().stream.as_ref().unwrap();
        assert!(stream.cancel.is_cancelled() && !stream.can_stop());
        h.send(Msg::StopTimeout(a.clone()));
        assert!(h.app().busy());
        click(&mut h, "Stop");
        assert!(!h.app().stream.as_ref().unwrap().can_stop());
        h.send(Msg::Events(vec![end(&h, &a, true)]));
        assert!(!h.app().busy(), "successful Stop left native chat busy");
        assert_eq!(h.app().draft, "Continue.");
        assert_eq!(h.app().attachments, [file]);
        assert!(
            matches!(h.app().entries.as_slice(), [Entry::Stopped {detail, ..}] if detail.contains("changes"))
        );
        click(&mut h, "Retry");
        let b = h.app().stream.as_ref().unwrap().request_id.clone();
        assert_ne!(a, b);
        assert!(
            matches!(h.app().entries.as_slice(), [Entry::User {content,..}] if content.contains("test"))
        );
        h.send(Msg::Stop(a.clone()));
        h.send(Msg::StopTimeout(a.clone()));
        h.send(Msg::SendRefused(a.clone(), "stale".into()));
        h.send(Msg::Events(vec![
            chat(&a, StreamEvent::Token("late".into())),
            WindowEvent::Reply(RequestEvent::Status(RequestEnd {
                request_id: a,
                status: Status::default(),
                stopped: true,
                local: Default::default(),
            })),
        ]));
        let stream = h.app().stream.as_ref().unwrap();
        assert_eq!(stream.request_id, b);
        assert!(!stream.cancel.is_cancelled() && !stream.stop_timed_out);
        assert!(stream.text.is_empty() && h.app().is_local());
    }

    #[test]
    fn stopped_partial_and_whitespace_replies_need_a_deliberate_followup() {
        for text in ["partial", " "] {
            let mut h = window(base());
            let id = start(&mut h);
            h.send(Msg::Events(vec![
                chat(&id, StreamEvent::Thought("transient".into())),
                chat(&id, StreamEvent::Token(text.into())),
            ]));
            click(&mut h, "Stop");
            h.send(Msg::Events(vec![end(&h, &id, true), end(&h, &id, true)]));
            if text.trim().is_empty() {
                assert!(!h.app().busy());
                assert_eq!(h.app().draft, "Continue.");
                assert!(matches!(
                    h.app().entries.as_slice(),
                    [Entry::Stopped { .. }]
                ));
                continue;
            }
            assert!(!h.app().busy() && h.app().draft.is_empty());
            assert!(
                matches!(h.app().entries.as_slice(), [Entry::User { .. }, Entry::Assistant { content, thinking: None, .. }]
                if content.starts_with(&format!("{text}{INTERRUPTED}")))
            );
            click(&mut h, "Draft continuation");
            assert!(!h.app().busy() && h.app().draft.starts_with("Continue"));
            h.send(Msg::Send);
            assert!(h.app().busy());
        }
    }

    #[test]
    fn stop_never_loses_busy_time_edits_or_the_matching_natural_finish() {
        let mut h = window(base());
        assert!(!h.app().tools);
        let a = start(&mut h);
        h.send(Msg::Draft("Second draft".into()));
        h.send(Msg::Saved(Err("earlier save failed".into())));
        h.send(Msg::Stop(a.clone()));
        h.send(Msg::Events(vec![end(&h, &a, true)]));
        assert_eq!(h.app().draft, "Continue.\nSecond draft");
        assert!(!h.app().can_retry());
        assert!(
            !h.app()
                .entries
                .iter()
                .any(|e| matches!(e, Entry::User { .. }))
        );
        let b = start(&mut h);
        h.send(Msg::Stop(b.clone()));
        h.send(Msg::Events(vec![
            chat(&b, StreamEvent::Token("  final  ".into())),
            chat(&b, StreamEvent::Finished),
        ]));
        assert!(h.app().busy());
        h.send(Msg::Events(vec![end(&h, &b, false)]));
        assert!(!h.app().busy());
        assert!(
            matches!(h.app().entries.last(), Some(Entry::Assistant {content, ..}) if content == "  final  ")
        );
    }

    #[test]
    fn failure_before_text_restores_input_but_partial_failure_keeps_the_answer() {
        let mut h = window(base());
        let a = start(&mut h);
        h.send(Msg::Events(vec![
            chat(&a, StreamEvent::Error("offline".into())),
            end(&h, &a, false),
        ]));
        assert_eq!(h.app().draft, "Continue.");
        assert!(visible(&mut h, "No answer received. Draft restored."));
        click(&mut h, "Retry");
        let b = h.app().stream.as_ref().unwrap().request_id.clone();
        h.send(Msg::Events(vec![
            chat(&b, StreamEvent::Token("first".into())),
            chat(&b, StreamEvent::Error("disconnected".into())),
            end(&h, &b, false),
        ]));
        assert!(h.app().can_continue() && !h.app().can_retry());
        assert!(
            matches!(h.app().entries.last(), Some(Entry::Assistant {content, ..})
            if content == &format!("first{INTERRUPTED}disconnected"))
        );
    }

    #[test]
    fn reopened_local_chat_restores_the_model_with_tools_off_and_reports_missing_file_bodies() {
        let app = base();
        let snap = Snap {
            status: app.status.clone(),
            providers: app.providers.clone(),
            models: Ok(local_models(false)),
        };
        let session = StoredSession {
            id: "saved".into(),
            title: "Test".into(),
            updated_ms: 1,
            grok_session: None,
            runtime: Some(StoredRuntime {
                provider: Some("local".into()),
                agent: true,
                model: Some(app.status.model.clone()),
                effort: Some("high".into()),
                routing_profile: Some("manual".into()),
            }),
            messages: vec![StoredMessage {
                math: None,
                stats: None,
                role: "user".into(),
                content: "Read the file".into(),
                thinking: None,
                attachments: vec![StoredAttachment {
                    name: "note.txt".into(),
                    kind: "text".into(),
                    mime: None,
                    size_bytes: 4,
                }],
            }],
        };
        let mut h = window(app);
        let mut retired = session.clone();
        retired.id = "retired".into();
        retired.runtime.as_mut().unwrap().provider = Some("grok".into());
        h.send(Msg::JobDone {
            job: Job::Open(retired.id.clone()),
            snap: snap.clone(),
            error: Some("The previous provider was removed.".into()),
            session: Some(Box::new(retired)),
        });
        assert!(h.app().is_local() && !h.app().tools);
        h.send(Msg::JobDone {
            job: Job::Open(session.id.clone()),
            snap,
            error: None,
            session: Some(Box::new(session)),
        });
        let app = h.app();
        assert!(!app.tools && app.is_local());
        assert_eq!(app.local.access.settings().mode, AccessMode::Chat);
        assert!(app.local.confirmed);
        assert_eq!(app.current_id, "saved");
        assert_eq!(app.status.model, "file:/models/qwen4.gguf");
        assert!(app.attachments.is_empty());
        assert!(
            matches!(app.entries.as_slice(), [Entry::User { content, .. }, Entry::Note(note)] if content == "Read the file" && note.contains("Reattach"))
        );
    }

    #[test]
    fn rejected_instructions_keep_the_draft_and_never_send_attachments() {
        let text = "/instructions set Use metres.";
        let mut app = base();
        app.draft = text.into();
        app.attachments.push(Attachment {
            name: "input".into(),
            kind: "text".into(),
            mime: "text/plain".into(),
            size: 1,
            data: "x".into(),
        });
        let mut h = window(app);
        click(&mut h, "Instructions");
        assert!(h.app().stream.is_none() && h.app().job.is_none());
        assert_eq!(h.app().draft, text);
        assert_eq!(h.app().attachments.len(), 1);
        h.send(Msg::Unattach(0));
        click(&mut h, "Instructions");
        h.send(Msg::Draft("New text".into()));
        h.send(Msg::LocalResult(Err(("invalid".into(), text.into()))));
        assert_eq!(h.app().draft, format!("{text}\nNew text"));
    }

    #[test]
    fn compact_is_a_local_command_only_when_sent_by_itself() {
        let mut h = window(base());
        h.send(Msg::Draft(" /compact ".into()));
        click(&mut h, "Compact");
        assert_eq!(h.app().job, Some(Job::Compact));
        assert!(h.app().stream.is_none() && h.app().entries.is_empty());
        h.send(Msg::Draft("Next question".into()));
        h.send(Msg::LocalResult(Ok("Compacted".into())));
        assert!(!h.app().busy());
        assert_eq!(h.app().draft, "Next question");
        assert!(matches!(h.app().entries.as_slice(), [Entry::Note(note)] if note == "Compacted"));
        h.send(Msg::Draft("/instructions set Work in metres.".into()));
        click(&mut h, "Instructions");
        assert_eq!(h.app().job, Some(Job::LocalCommand));
        assert!(h.app().stream.is_none());
        h.send(Msg::LocalResult(Ok("Local system prompt".into())));
        assert_eq!(h.app().entries.len(), 2);
        h.send(Msg::Draft("/context".into()));
        click(&mut h, "Context");
        assert_eq!(h.app().job, Some(Job::LocalCommand));
        assert!(h.app().stream.is_none());
        h.send(Msg::LocalResult(Ok("Local context".into())));
        assert_eq!(h.app().entries.len(), 3);

        for (local, attached, text) in [
            (true, false, "/compact this"),
            (false, false, "/compact"),
            (true, true, "/compact"),
            (true, true, "/context"),
            (false, false, "/context"),
            (true, false, "/instructions.txt"),
            (false, false, "/instructions"),
        ] {
            let mut app = base();
            if !local {
                cloud(&mut app);
            }
            if attached {
                app.attachments.push(Attachment {
                    name: "input".into(),
                    kind: "text".into(),
                    mime: "text/plain".into(),
                    size: 1,
                    data: "x".into(),
                });
            }
            app.draft = text.into();
            let mut h = window(app);
            click(&mut h, "Send");
            assert!(h.app().stream.is_some());
            assert!(
                matches!(h.app().entries.last(), Some(Entry::User {display, ..}) if display == text)
            );
        }
    }

    fn activity(id: &str, event: LocalActivity) -> WindowEvent {
        WindowEvent::Local(id.into(), event)
    }

    fn visible(h: &mut Headless<ConsApp>, text: &str) -> bool {
        h.access_tree(WindowId::MAIN)
            .unwrap()
            .nodes
            .values()
            .any(|node| node.access.name.contains(text))
    }

    #[test]
    fn feed_thoughts_stay_with_the_reported_event_and_selected_agent() {
        let thought = |text: &str| FeedEvent {
            kind: "thinking".into(),
            text: text.into(),
            name: None,
            error: false,
            at: None,
        };
        let update = |events, reset| {
            Msg::Feed(
                "c1".into(),
                Ok(Feed {
                    events,
                    reset,
                    cursor: 42,
                    tail: false,
                }),
            )
        };
        let mut app = base();
        app.place = Place::Agents;
        app.agent = Some("c1".into());
        app.open_reasoning.push(1);
        let mut h = window(app);
        h.send(update(
            vec![thought(" "), thought("Original agent note")],
            false,
        ));
        assert!(!visible(&mut h, "Original agent note"));
        click(&mut h, "Show thoughts");
        assert!(visible(&mut h, "Original agent note"));
        press(&mut h, Key::Space, Modifiers::default());
        assert!(!visible(&mut h, "Original agent note"));
        press(&mut h, Key::Enter, Modifiers::default());
        h.send(update(vec![thought("Later note"); KEEP_FEED - 1], false));
        assert_eq!(h.app().open_feed_thoughts, [0]);
        assert!(!visible(&mut h, "Later note"));
        h.send(update(vec![thought("Last note")], false));
        assert!(h.app().open_feed_thoughts.is_empty());
        h.send(update(vec![thought("New transcript")], true));
        click(&mut h, "Show thoughts");
        h.send(update(vec![thought("Replaced note")], true));
        assert!(!visible(&mut h, "Replaced note"));
        click(&mut h, "Show thoughts");
        h.send(Msg::SelectAgent("x1".into()));
        h.send(update(vec![thought("Stale update")], true));
        assert!(h.app().open_feed_thoughts.is_empty());
        assert_eq!(h.app().open_reasoning, [1]);
        assert!(!visible(&mut h, "Stale update"));
    }

    #[test]
    fn saved_unsupported_file_keeps_the_draft_and_starts_no_stream() {
        let mut app = base();
        app.status.model = "file:SmolLM2.gguf".into();
        app.draft = "Keep my question".into();
        app.entries.push(Entry::Stopped {
            detail: "Draft restored.".into(),
            retry: true,
        });
        let mut h = window(app);
        assert!(!h.app().can_retry());
        h.send(Msg::Send);
        h.send(Msg::Send);
        assert_eq!(h.app().entries.len(), 1);
        assert_eq!(h.app().draft, "Keep my question");
        assert!(h.app().stream.is_none());
        assert!(visible(&mut h, "Choose a supported local model."));
    }

    #[test]
    fn live_document_window_supersedes_the_target() {
        let mut app = base();
        reading_document(&mut app);
        let mut h = window(app);
        h.send(Msg::Ignore);
        h.settle();
        assert!(visible(&mut h, "Read 280,576 / 1,000,095 tokens"));
        assert!(visible(&mut h, "1,000,095 / 1,024,000"));
        assert!(visible(&mut h, "17 routed layers"));
        assert!(!visible(&mut h, "1,048,576"));
    }

    #[test]
    fn typed_activity_survives_a_fast_compaction_and_never_interprets_provider_text() {
        use LocalActivity::*;
        let mut app = base();
        app.tools = true;
        let mut h = window(app);
        let id = start(&mut h);
        let ready = |window| Ready {
            model_id: "file:/models/qwen4.gguf".into(),
            profile: "Qwen4",
            window,
            reported: Some(8192),
        };
        h.send(Msg::Events(vec![
            activity("other", ready(12)),
            activity(&id, ready(8192)),
            activity(&id, Preflight { window: 8192 }),
            activity(&id, Measured { prompt: 7999 }),
            activity(
                &id,
                Compacting {
                    before_bytes: 29_100,
                },
            ),
        ]));
        assert!(visible(&mut h, "Compacting context"));
        assert!(visible(&mut h, "7,999 / 8,192"));
        h.send(Msg::Events(vec![
            activity(
                &id,
                Compacted {
                    before_bytes: 29_100,
                    after_bytes: 4_400,
                },
            ),
            activity(
                &id,
                Generating {
                    window: 8192,
                    output_limit: 2048,
                },
            ),
            chat(&id, StreamEvent::Thought("▸ pretend · hidden-path".into())),
        ]));
        assert_eq!(h.app().context.prompt, None);
        assert!(visible(&mut h, "29,100 → 4,400 message bytes"));
        assert!(!visible(&mut h, "hidden-path"));
        assert_eq!(h.app().stream.as_ref().unwrap().label(), "Thinking");
        click(&mut h, "Show thoughts");
        assert!(visible(&mut h, "hidden-path"));
        click(&mut h, "Hide thoughts");
        h.send(Msg::Events(vec![
            chat(&id, StreamEvent::Token("Checking.".into())),
            activity(&id, ToolStarted { name: "read_file" }),
            activity(&id, Preview("private preview".into())),
        ]));
        assert!(visible(&mut h, "read_file"));
        assert!(!visible(&mut h, "private preview"));
        h.send(Msg::Events(vec![
            activity(
                &id,
                ToolFinished {
                    name: "read_file",
                    success: false,
                    skipped: false,
                },
            ),
            activity(&id, Preflight { window: 8192 }),
            activity(
                &id,
                Generating {
                    window: 8192,
                    output_limit: 1024,
                },
            ),
            activity(
                &id,
                Usage {
                    request_ms: 1230,
                    decode_tenths: None,
                    prompt: Some(482),
                    cached: Some(10),
                    output: Some(24),
                    reasoning: Some(8),
                },
            ),
            chat(&id, StreamEvent::Token(" Done.".into())),
        ]));
        assert!(visible(&mut h, "1 failed"));
        assert!(visible(&mut h, "482 / 8,192"));
        assert_eq!(h.app().stream.as_ref().unwrap().label(), "Answering");
        click(&mut h, "Show thoughts");
        h.send(Msg::Events(vec![
            chat(&id, StreamEvent::Finished),
            activity(&id, ready(400)),
            end(&h, &id, false),
            activity(&id, ready(200)),
        ]));
        assert!(visible(&mut h, "Hide thoughts"));
        assert!(visible(&mut h, "hidden-path"));
        assert!(!visible(&mut h, "private preview"));
        click(&mut h, "Show activity");
        assert!(visible(&mut h, "private preview"));
        assert!(visible(&mut h, "Last of 2 requests"));
        assert!(visible(&mut h, "482 input (10 cached)"));
        assert!(visible(&mut h, "24 output (8 reasoning)"));
        assert!(visible(&mut h, "19.5 output tok/s including prefill"));
        assert!(visible(&mut h, "First answer text"));
        assert_eq!(h.app().context.window, Some(8192));
        click(&mut h, "Hide thoughts");
        assert!(visible(&mut h, "private preview"));
        assert!(!visible(&mut h, "hidden-path"));
        click(&mut h, "Hide activity");
        assert!(!visible(&mut h, "private preview"));
        press(&mut h, Key::Space, Modifiers::default());
        assert!(visible(&mut h, "private preview"));
        press(&mut h, Key::Enter, Modifiers::default());
        assert!(!visible(&mut h, "private preview"));
    }

    #[test]
    fn context_actions_are_local_and_preserve_the_draft() {
        let mut app = base();
        app.context.window = Some(4096);
        app.context.active = true;
        app.context.profile = "Qwen4";
        app.context.prompt = Some(3800);
        app.draft = "Next prompt".into();
        app.attachments.push(Attachment {
            kind: "text".into(),
            name: "untouched.md".into(),
            mime: "text/plain".into(),
            size: 4,
            data: "body".into(),
        });
        let mut h = window(app);
        click(&mut h, "Show Context · 3,800 / 4,096");
        assert!(visible(&mut h, "92.8%"));
        click(&mut h, "Compact now");
        assert!(visible(&mut h, "Compacting context"));
        h.send(Msg::Compacted(Some((1234, 321))));
        assert_eq!(h.app().context.prompt, None);
        assert!(visible(&mut h, "1234 to 321 bytes"));
        click(&mut h, "Compact now");
        h.send(Msg::Compacted(None));
        assert!(visible(&mut h, "already compact"));
        click(&mut h, "Inspect context");
        h.send(Msg::LocalResult(Err((
            "Context expired".into(),
            String::new(),
        ))));
        assert_eq!(h.app().draft, "Next prompt");
        assert_eq!(h.app().attachments[0].name, "untouched.md");
        assert!(h.app().stream.is_none());
        assert!(visible(&mut h, "Context expired"));
    }

    #[test]
    fn stopping_after_a_tool_keeps_receipts_and_notes_do_not_take_away_recovery() {
        use LocalActivity::*;
        let mut app = base();
        app.tools = true;
        let mut h = window(app);
        let id = start(&mut h);
        h.send(Msg::Events(vec![
            activity(&id, ToolStarted { name: "read_file" }),
            chat(&id, StreamEvent::Thought("delayed".into())),
        ]));
        assert_eq!(h.app().stream.as_ref().unwrap().label(), "Running tool");
        h.send(Msg::Events(vec![
            activity(
                &id,
                ToolFinished {
                    name: "read_file",
                    success: true,
                    skipped: false,
                },
            ),
            activity(&id, Preview("result only in this chat".into())),
            activity(&id, ContextRetained),
            end(&h, &id, true),
        ]));
        assert!(h.app().context.active);
        assert!(h.app().can_retry());
        click(&mut h, "Show activity");
        assert!(visible(&mut h, "result only in this chat"));
        assert!(!visible(&mut h, "delayed"));
        h.send(Msg::InspectContext);
        h.send(Msg::LocalResult(Ok("Local context".into())));
        click(&mut h, "Retry");
        let next = h.app().stream.as_ref().unwrap().request_id.clone();
        assert_ne!(id, next);
        h.send(Msg::Events(vec![
            chat(&next, StreamEvent::Token("Visible partial".into())),
            end(&h, &next, true),
        ]));
        h.send(Msg::CompactContext);
        h.send(Msg::Compacted(None));
        click(&mut h, "Draft continuation");
        assert!(
            h.app()
                .draft
                .contains("continue from the interrupted reply")
        );
    }

    #[test]
    fn worker_resolution_and_provider_fallback_never_reuse_another_models_counts() {
        use LocalActivity::*;
        let mut app = base();
        app.status.model = "auto".into();
        app.context.window = Some(65_536);
        app.context.reported = Some(65_536);
        app.context.prompt = Some(100);
        let mut h = window(app);
        let id = start(&mut h);
        h.send(Msg::Events(vec![
            activity(&id, Resolving),
            activity(
                &id,
                Loading {
                    model_id: "file:Qwen3-8B".into(),
                },
            ),
        ]));
        assert!(visible(&mut h, "Automatic · Qwen3 8B"));
        assert!(visible(&mut h, "Show Context · At load"));
        assert_eq!(h.app().context.reported, None);
        h.send(Msg::Events(vec![
            activity(
                &id,
                Ready {
                    model_id: "file:Qwen3-8B".into(),
                    profile: "Qwen 3",
                    window: 0,
                    reported: Some(0),
                },
            ),
            chat(&id, StreamEvent::Thought("Earlier attempt".into())),
        ]));
        let first_text = h.app().stream.as_ref().unwrap().run.stats.first_text_ms;
        assert!(first_text.is_none());
        h.send(Msg::Events(vec![activity(
            &id,
            RouteSelected {
                provider: "claude".into(),
            },
        )]));
        assert!(visible(&mut h, "Automatic route"));
        assert_eq!(
            h.app().stream.as_ref().unwrap().run.stats.first_text_ms,
            first_text
        );
        assert!(visible(&mut h, "Show Context · Unknown"));
        assert!(!visible(&mut h, "Show thoughts"));
        h.send(Msg::Events(vec![
            chat(&id, StreamEvent::Token("Cloud answer".into())),
            chat(&id, StreamEvent::Finished),
            WindowEvent::Reply(RequestEvent::Status(RequestEnd {
                request_id: id,
                status: Status {
                    provider: "claude".into(),
                    model: "opus".into(),
                    ..Default::default()
                },
                stopped: false,
                local: Default::default(),
            })),
        ]));
        h.send(Msg::RouteModels(
            "claude".into(),
            Ok(vec![model("opus", "Claude", 1_000_000)]),
        ));
        assert!(visible(&mut h, "Show Context · 1,000,000 tokens"));
        assert!(
            matches!(h.app().entries.last(),Some(Entry::Assistant{local:false,thinking:None,stats:Some(s),..}) if s.window.is_none())
        );
    }

    #[test]
    fn cloud_unknown_window_does_not_expose_local_actions() {
        let mut app = base();
        cloud(&mut app);
        if let Load::Ready(models) = &mut app.models {
            models[0].context_window = None;
        }
        let mut h = window(app);
        click(&mut h, "Show Context · Unknown");
        assert!(visible(&mut h, "Window not reported"));
        assert!(!visible(&mut h, "Compact now"));
        assert!(!visible(&mut h, "Inspect context"));
        press(&mut h, Key::Escape, Modifiers::default());
        assert!(!h.app().show_context);
    }

    #[test]
    fn a_new_chat_offers_running_programs_by_name_then_files() {
        let mut app = base();
        choosing(&mut app);
        let choices = app.local_choices();
        let ids: Vec<_> = choices.iter().map(|(_, m)| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "http://127.0.0.1:11434#qwen3:8b",
                "http://127.0.0.1:1234#mistral-small",
                "file:/models/gemma.gguf"
            ]
        );
        let mut h = window(app);
        assert!(visible(&mut h, "Ollama") && visible(&mut h, "LM Studio"));
        assert!(visible(&mut h, "127.0.0.1:11434 · 2 models"));
        assert!(visible(&mut h, "llama.cpp"));
        h.send(Msg::LocalModels(vec![model("auto", "Automatic", 0)]));
        assert!(visible(&mut h, "llama-server on PATH"));
    }

    #[test]
    fn escape_closes_a_menu_and_alt_digits_change_place() {
        let mut h = window(base());
        h.send(Msg::OpenMenu(
            MenuKind::Model,
            Rect::new(470.0, 724.0, 110.0, 32.0),
        ));
        assert!(h.app().menu.is_some());
        press(&mut h, Key::Escape, Modifiers::default());
        assert!(h.app().menu.is_none());
        press(
            &mut h,
            Key::Char('2'),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert!(h.app().place == Place::Agents);
        press(
            &mut h,
            Key::Char('1'),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert!(h.app().place == Place::Chat);
    }

    #[test]
    fn a_catalog_change_reanchors_the_menu_without_changing_the_model() {
        let mut app = base();
        app.draft = "Keep this".into();
        let mut h = window(app);
        h.send(Msg::OpenMenu(
            MenuKind::Model,
            Rect::new(470.0, 724.0, 110.0, 32.0),
        ));
        let original = h.app().menu_serial;
        h.send(Msg::LocalModels(local_models(false)));
        assert_eq!(h.app().menu_serial, original);
        // The additional item must belong to the selected engine.
        let mut more = local_models(true);
        more.push(local_file("file:/zz.gguf", "Zed", "", "Q8", "Home", 4096));
        h.send(Msg::LocalModels(more));
        assert_eq!(h.app().menu_serial, original);
        assert_eq!(h.app().status.model, "file:/models/qwen4.gguf");
        assert_eq!(h.app().draft, "Keep this");
        press(&mut h, Key::End, Modifiers::default());
        h.send(Msg::LocalModels(local_models(false)));
        press(&mut h, Key::Enter, Modifiers::default());
        assert!(h.app().menu.is_some());
        press(&mut h, Key::Home, Modifiers::default());
        press(&mut h, Key::Enter, Modifiers::default());
        assert!(h.app().menu.is_none());
    }

    #[test]
    fn keyboard_letters_cycle_families_and_escape_keeps_the_selection() {
        let mut h = window(base());
        h.settle();
        click(&mut h, "Model");
        h.settle();
        for prefix in ["Qwen3 8B", "Qwen4 35B A3B"] {
            press(&mut h, Key::Char('q'), Modifiers::default());
            assert!(
                h.access_tree(WindowId::MAIN)
                    .unwrap()
                    .nodes
                    .values()
                    .any(|n| n.access.role == wisp::ui::access::Role::List
                        && n.access.name == "Model"
                        && n.access.description.starts_with(prefix))
            );
        }
        press(&mut h, Key::Escape, Modifiers::default());
        assert!(h.app().menu.is_none());
        assert_eq!(h.app().status.model, "file:/models/qwen4.gguf");
    }

    #[test]
    fn a_menu_is_worked_from_the_keyboard() {
        let mut h = window(base());
        h.send(Msg::OpenMenu(
            MenuKind::Model,
            Rect::new(470.0, 724.0, 110.0, 32.0),
        ));
        press(&mut h, Key::Down, Modifiers::default());
        press(&mut h, Key::Enter, Modifiers::default());
        // No backend here, so the choice starts a job that never returns;
        // what matters is that the menu closed on the chosen item.
        assert!(h.app().menu.is_none());
    }
}
