//! `consilium --shots <dir>`: draws every view with made-up content into PNG
//! files, without a display and without a backend, so the interface can be
//! checked without touching anyone's chats, agents or providers. Nothing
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
            "grok" => "xAI",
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
        supports_effort: true,
        efforts: efforts(),
    }
}

/// The local agent's models: Automatic, two model files, and with the
/// engine running, the model it serves.
fn local_models(running: bool) -> Vec<ModelInfo> {
    let mut v = vec![
        ModelInfo {
            context_window: None,
            ..model("auto", "Automatic", 0)
        },
        model("file:Qwen4-35B-A3B", "Qwen 4 35B A3B", 65_536),
        model("file:Inkling-14B", "Inkling 14B", 32_768),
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

const ANSWER: &str = "The composer wraps wisp's text field instead of changing it, so **Enter sends** and Shift+Enter starts a new line.\n\n## What changed\n\n- `ChatInput` takes Enter before the field does.\n- The field grows to eight lines, then scrolls.\n- Ctrl+Enter still sends, as wisp's own field does.\n\n```rust\nEvent::Key(k) if k.key == Key::Enter && !k.mods.shift => {\n    cx.emit(on_send);\n}\n```\n\nSee [the wisp README](https://example.com/wisp) for the widget contract.";

fn base() -> ConsApp {
    let mut app = ConsApp::new(None, None, true, util::utc_offset());
    app.status = Status {
        provider: "local".into(),
        mode: String::new(),
        model: "file:Qwen4-35B-A3B".into(),
        effort: "high".into(),
        session: String::new(),
        session_id: None,
        routing_profile: "manual".into(),
        route_explanation: String::new(),
        error: None,
    };
    app.providers = vec![
        provider("grok", "Grok", false, true),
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
        ("Qwen 4 tool-call repair cases", "local", 3 * 3_600_000),
        (
            "Why the field drops frames on resize",
            "grok",
            day + 3_600_000,
        ),
        ("wisp text input and IME", "codex", 2 * day),
        ("Quantization notes", "local", 5 * day),
        ("Konsole D-Bus typing", "claude", 12 * day),
        ("Engine contract review", "grok", 40 * day),
        ("Gemini 3 long-context test", "gemini", 41 * day),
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
    app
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
            "parser rewrite",
            "busy",
            &format!("{home}/projects/parser"),
            None,
            52,
            false,
        ),
        a(
            "c1a",
            "claude",
            "Benchmark the lexer",
            "busy",
            &format!("{home}/projects/parser/lexer"),
            Some("c1"),
            30,
            false,
        ),
        a(
            "x1",
            "codex",
            "matrix kernels",
            "waiting",
            "/srv/work/kernels",
            None,
            95,
            true,
        ),
        a(
            "x1a",
            "codex",
            "tiling",
            "done",
            "/srv/work/kernels",
            Some("x1"),
            60,
            true,
        ),
        a(
            "c2",
            "claude",
            "notes cleanup",
            "idle",
            &format!("{home}/Documents/notes"),
            None,
            240,
            false,
        ),
    ]
}

fn conversation(app: &mut ConsApp) {
    app.current_id = "s2".into();
    app.entries = vec![
        Entry::User { content: "How does the composer send on Enter without changing wisp?".into(), display: "How does the composer send on Enter without changing wisp?".into(), attachments: vec![] },
        Entry::Assistant { content: ANSWER.into(), thinking: Some("The text input inserts a newline on Enter in multi-line mode.\nA wrapper widget can take the key first and forward everything else.".into()) },
        Entry::User {
            content: "And when the reply is cut off?".into(),
            display: "And when the reply is cut off?".into(),
            attachments: vec![StoredAttachment { kind: "image".into(), name: "trace.png".into(), mime: Some("image/png".into()), size_bytes: 1000 }],
        },
        Entry::Assistant { content: format!("The partial answer is kept and saved, marked as cut off, so nothing written is lost.{INTERRUPTED}the provider closed the stream"), thinking: None },
    ];
    app.open_reasoning = vec![1];
}

struct Shot {
    name: &'static str,
    size: (f32, f32),
    setup: fn(&mut ConsApp),
    /// After the first frame: clicks, keys.
    act: fn(&mut Headless<ConsApp>),
}

fn none(_: &mut Headless<ConsApp>) {}

pub fn shots(dir: &Path) -> std::io::Result<()> {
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
            name: "chat-conversation-small",
            size: (880.0, 560.0),
            setup: conversation,
            act: none,
        },
        Shot {
            name: "chat-thinking",
            size: (1180.0, 800.0),
            setup: |app| {
                app.entries = vec![Entry::User {
                    content: "Compare the two quantization runs.".into(),
                    display: "Compare the two quantization runs.".into(),
                    attachments: vec![],
                }];
                app.stream = Some(Stream {
                    request_id: "r".into(),
                    text: String::new(),
                    thinking: "Reading both logs.\nThe second run used a wider group size, which explains the lower error on the attention weights.".into(),
                    stopping: false,
                    draft: String::new(),
                    attachments: vec![],
                });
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
                app.draft = "Compare the two quantization runs.".into();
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
                    session: StoredSession {
                        id: "x".into(),
                        title: "Old notes on the router".into(),
                        updated_ms: 0,
                        grok_session: None,
                        runtime: None,
                        messages: vec![],
                    },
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
                    e(
                        "user",
                        "Port the composer to wisp and keep Enter to send.",
                        None,
                        false,
                    ),
                    e(
                        "thinking",
                        "The text input inserts a newline on Enter in multi-line mode, so the composer wraps it and takes Enter first.",
                        None,
                        false,
                    ),
                    e(
                        "tool",
                        "rg -n \"Key::Enter\" src/ui/widgets/text_input.rs",
                        Some("Bash"),
                        false,
                    ),
                    e(
                        "tool_result",
                        "724:            Key::Enter => {\n725:                if self.multiline && !m.command() {",
                        None,
                        false,
                    ),
                    e("tool", "cargo test -p consilium-app", Some("Bash"), false),
                    e(
                        "tool_result",
                        "error[E0599]: no method named `focus_now` found",
                        None,
                        true,
                    ),
                    e(
                        "assistant",
                        "The composer now sends on **Enter** and keeps Shift+Enter for a new line.",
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
        let mut hl = Headless::new(app, opts, 1.0);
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
