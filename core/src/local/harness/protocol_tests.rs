//! No model or user files. The peer can only suggest writes into this test's empty directory.
use super::*;
use crate::api::stream_event_channel;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("consilium-calls-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn workspace(&self) -> Workspace {
        Workspace::new(self.0.clone())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Peer {
    client: reqwest::Client,
    profile: ModelProfile,
    base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Peer {
    async fn new(status: u16, data: &str) -> Self {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let reply = format!("HTTP/1.1 {status} Test\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{data}");
        let task = tokio::spawn(async move {
            let (socket, _) = server.accept().await.unwrap();
            let mut input = BufReader::new(socket);
            let mut line = String::new();
            let mut length = 0;
            while input.read_line(&mut line).await.unwrap() != 0 && line != "\r\n" {
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            input.read_exact(&mut vec![0; length]).await.unwrap();
            input.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let mut profile = crate::local::profile::profile_for("Qwen4");
        profile.max_turns = 1;
        Self {
            client,
            profile,
            base,
            task,
        }
    }

    fn session(&self) -> Session<'_> {
        Session {
            client: &self.client,
            base_url: &self.base,
            model: "Qwen4",
            profile: &self.profile,
            effort: None,
            info: EngineInfo::default(),
            context_tokens: 65_536,
        }
    }

    async fn stream(self, tools: bool) -> Result<Turn, String> {
        let (ui, _rx) = ui();
        let mut answer = String::new();
        let body = if tools {
            json!({"tools":tool_schemas()})
        } else {
            json!({})
        };
        let result = self
            .session()
            .stream_turn(&body, &ui, Some(&mut answer))
            .await;
        self.task.await.unwrap();
        result
    }
}

#[tokio::test]
async fn stream_diagnostics_show_recovery_without_echoing_the_worker() {
    for (detail, expected) in [
        ("CUDA_ERROR_OUT_OF_MEMORY: secret text", "GPU ran out"),
        ("oversize Glimmer recipient", "unreadable message header"),
        ("unknown secret text", "error while streaming"),
    ] {
        let data = format!("data: {}\n\n", json!({"error":{"message":detail}}));
        let error = Peer::new(200, &data).await.stream(false).await.unwrap_err();
        assert!(
            error.contains(expected) && !error.contains("secret"),
            "{error}"
        );
    }
}

fn ui() -> (RequestUi, crate::api::StreamEventReceiver) {
    let (tx, rx) = stream_event_channel();
    (
        Ui {
            tx,
            cancel: CancellationToken::new(),
        }
        .observe(None),
        rx,
    )
}

#[tokio::test]
async fn measured_preflight_and_unreducible_input_are_distinct() {
    use LocalActivity::*;
    let peer = Peer::new(200, r#"{"prompt_tokens":251}"#).await;
    let mut session = peer.session();
    session.info.count_tokens = true;
    let (sink, events) = std::sync::mpsc::channel();
    let (tx, _rx) = stream_event_channel();
    let ui = Ui {
        tx,
        cancel: CancellationToken::new(),
    }
    .observe(Some(std::sync::Arc::new(move |e| sink.send(e).unwrap())));
    let mut history = History::new(vec![json!({"role":"user","content":"hello"})]);
    session
        .prepare(&mut history, false, 4096, &ui)
        .await
        .unwrap();
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [Preflight { window: 4096 }, Measured { prompt: 251 },]
    );
    session.info.count_tokens = false;
    let mut protected = History::new(vec![
        json!({"role":"system","content":"keep"}),
        json!({"role":"user","content":"q".repeat(16000)}),
    ]);
    let before_bytes = crate::local::context::bytes(&protected.messages());
    assert!(session
        .prepare(&mut protected, false, 4096, &ui)
        .await
        .is_err());
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            Preflight { window: 4096 },
            Compacting { before_bytes },
            Unchanged { before_bytes },
        ]
    );
    peer.task.await.unwrap();
}

#[tokio::test]
async fn rejected_batch_has_only_skipped_tool_outcomes() {
    use LocalActivity::*;
    let (sink, events) = std::sync::mpsc::channel();
    let (tx, _rx) = stream_event_channel();
    let ui = Ui {
        tx,
        cancel: CancellationToken::new(),
    }
    .observe(Some(std::sync::Arc::new(move |e| sink.send(e).unwrap())));
    let dir = Scratch::new();
    dispatch_batch(
        vec![
            write("one", "private"),
            call("two", "not_a_tool", json!({})),
        ],
        "",
        "",
        &mut vec![],
        &mut dir.workspace(),
        &ui,
    )
    .await;
    let statuses: Vec<_> = events
        .try_iter()
        .filter(|e| !matches!(e, Preview(_)))
        .collect();
    assert_eq!(
        statuses,
        [
            ToolFinished {
                name: "write_file",
                success: false,
                skipped: true
            },
            ToolFinished {
                name: "unknown",
                success: false,
                skipped: true
            },
        ]
    );
    assert!(!dir.0.join("private").exists());
}

const DONE: &str = "data: [DONE]\n\n";

fn event(choice: Value) -> String {
    format!("data: {}\n\n", json!({"id":"local-1", "choices":[choice]}))
}

async fn single_turn(dir: &Scratch, choice: Value) -> Result<String, String> {
    let peer = Peer::new(200, &(event(choice) + DONE)).await;
    let (ui, _rx) = ui();
    let wire = vec![
        json!({"role":"system","content":"test"}),
        json!({"role":"user","content":"test"}),
    ];
    let outcome = run(
        &peer.session(),
        &mut History::new(wire),
        true,
        &mut dir.workspace(),
        &ui,
    )
    .await;
    peer.task.await.unwrap();
    outcome.map(|(text, _)| text)
}

#[tokio::test]
async fn examples_remain_visible_without_dispatch() {
    let dir = Scratch::new();
    let text = r#"Example:
```
<tool_call><function=write_file><parameter=path>probe</parameter><parameter=content>x</parameter></function></tool_call>
```"#;
    for text in [
        text,
        r#"{"name":"write_file","arguments":{"path":"probe","content":"x"}}"#,
        r#"<tool_call>{"name":"write_file","arguments":{"path":"probe","content":"x"}}</tool_call>"#,
        "Example: <function=write_file><parameter=path>probe</parameter><parameter=content>x</parameter></function>",
    ] {
        let reply = single_turn(&dir, json!({"delta":{"content":text},"finish_reason":"stop"})).await.unwrap();
        assert!(!dir.0.join("probe").exists());
        assert_eq!(reply,text);
    }
}

#[tokio::test]
async fn dense_tool_steps_respect_the_same_effort_as_chat() {
    let profile = crate::local::profile::profile_for("qwen3");
    let client = reqwest::Client::new();
    let mut session = Session {
        client: &client,
        base_url: "http://127.0.0.1",
        model: "q3",
        profile: &profile,
        effort: None,
        info: EngineInfo::default(),
        context_tokens: profile.context.into(),
    };
    let (ui, _rx) = ui();
    let mut history = History::new(vec![json!({"role":"user","content":"Inspect this file."})]);
    for (effort, tools, budget) in [
        (None, true, json!(1536)),
        (Some("medium"), true, json!(1536)),
        (None, false, json!(1536)),
        (Some("high"), true, json!(4096)),
        (Some("low"), true, Value::Null),
        (Some("max"), true, Value::Null),
    ] {
        session.effort = effort;
        let body = session
            .prepare(&mut history, tools, 16384, &ui)
            .await
            .unwrap();
        assert_eq!(body["reasoning_budget_tokens"], budget);
    }
    history.feedback("Check again.");
    session.effort = None;
    let body = session
        .prepare(&mut history, true, 16384, &ui)
        .await
        .unwrap();
    assert_eq!(body["reasoning_budget_tokens"], 1536);
    assert_eq!(body["tools"].as_array().unwrap().len(), 6);
    history.accepted(Some(100), Some("previous".into()));
    history.feedback("calculate 9/8");
    assert!(!history.select_calculator());
    assert!(history.response.is_some());
    history.follow_up("Check 9 / 8.".into());
    let body = session
        .prepare(&mut history, true, 16384, &ui)
        .await
        .unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), 7);
    assert!(history.response.is_none());
    history.feedback("Use only advertised tools.");
    assert!(history.select_calculator());
    history.follow_up("Review calculator.rs".into());
    assert!(history.select_calculator());
    history.follow_up("Review recalculated_cost()".into());
    assert!(!history.select_calculator());
}

#[tokio::test]
async fn an_exhausted_budget_is_not_a_successful_answer() {
    let dir = Scratch::new();
    let limited = json!({"delta":{"content":"Almost"},"finish_reason":"length"});
    assert!(single_turn(&dir, limited)
        .await
        .unwrap_err()
        .contains("output limit"));
    let write = json!({"delta":{"tool_calls":[
        {"index":0,"id":"a","type":"function","function":{"name":"write_file","arguments":r#"{"path":"probe","content":"x"}"#}}
    ]},"finish_reason":"tool_calls"});
    assert!(single_turn(&dir, write)
        .await
        .unwrap_err()
        .contains("tool turns"));
    assert_eq!(fs::read_to_string(dir.0.join("probe")).unwrap(), "x");
}

#[tokio::test]
async fn invalid_second_call_prevents_the_first_write() {
    let dir = Scratch::new();
    let choice = json!({"delta":{"tool_calls":[
        {"index":0,"id":"a","type":"function","function":{"name":"write_file","arguments":r#"{"path":"probe","content":"x"}"#}},
        {"index":1,"id":"b","type":"function","function":{"name":"write_file","arguments":r#"{"path":"other"}"#}}
    ]},"finish_reason":"tool_calls"});
    let _ = single_turn(&dir, choice).await;
    assert!(!dir.0.join("probe").exists());
}

fn call(id: &str, name: &str, arguments: Value) -> WireCall {
    WireCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

fn write(id: &str, path: &str) -> WireCall {
    call(id, "write_file", json!({"path":path,"content":"test"}))
}

#[tokio::test]
async fn interleaved_calls_run_in_index_order_with_complete_canonical_results() {
    let dir = Scratch::new();
    let mut data = event(
        json!({"index":0, "delta":{"role":"assistant","reasoning_content":"check", "tool_calls":[
            {"index":1,"id":"read","type":"function","function":{"name":"read_","arguments":"{\"path\":\""}},
            {"index":0,"id":"write","type":"function","function":{"name":"write_","arguments":"{\"path\":\"probe\","}}
        ]}}),
    );
    data += &event(json!({"delta":{"tool_calls":[
        {"index":0,"function":{"name":"file","arguments":"\"content\":\"  café 🌏\\n\"}"}},
        {"index":1,"id":"read","function":{"name":"file","arguments":"probe\"}"}}
    ]},"finish_reason":"tool_calls"}));
    data += "data: {\"id\":\"local-1\",\"choices\":[],\"usage\":{\"completion_tokens\":30}}\n\n";
    data += DONE;
    let turn = Peer::new(200, &data).await.stream(true).await.unwrap();
    assert_eq!(turn.response_id.as_deref(), Some("local-1"));
    assert_eq!(turn.usage.unwrap()["completion_tokens"], 30);
    assert_eq!(turn.calls.len(), 2);
    let (ui, _rx) = ui();
    let batch = dispatch_batch(
        turn.calls,
        "",
        &turn.reasoning,
        &mut Vec::new(),
        &mut dir.workspace(),
        &ui,
    )
    .await;
    assert_eq!(batch.statuses, [CallStatus::Completed; 2]);
    assert_eq!(
        fs::read_to_string(dir.0.join("probe")).unwrap(),
        "  café 🌏\n"
    );
    assert_eq!(batch.messages.len(), 3);
    assert_eq!(batch.messages[0]["reasoning_content"], "check");
    assert_eq!(
        batch.messages[0]["tool_calls"][0]["function"]["arguments"],
        r#"{"content":"  café 🌏\n","path":"probe"}"#
    );
    assert_eq!(batch.messages[1]["tool_call_id"], "write");
    assert_eq!(batch.messages[2]["tool_call_id"], "read");
    assert_eq!(batch.messages[2]["content"], "1\t  café 🌏\n");
}

#[tokio::test]
async fn ambiguous_or_unfinished_call_batches_never_escape_the_stream() {
    let first = json!({"index":0,"id":"a","type":"function","function":{"name":"write_file","arguments":r#"{"path":"probe","content":"x"}"#}});
    let start = event(json!({"delta":{"tool_calls":[first]}}));
    let stop = event(json!({"delta":{},"finish_reason":"stop"}));
    let close = event(json!({"delta":{},"finish_reason":"tool_calls"}));
    let length = event(json!({"delta":{},"finish_reason":"length"}));
    let worker_error = "data: {\"error\":{\"message\":\"worker exited\"}}\n\n";
    for suffix in [
        String::new(), DONE.into(), stop.clone()+DONE, length+DONE, close.clone(),
        close.clone()+"data: [DONE]\n", close.clone()+&stop+DONE,
        close.clone()+&start+DONE, close.clone()+worker_error,
        close.replace("local-1","local-2")+DONE,
        "data: {broken\n\n".to_string()+&close+DONE,
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\",\"finish_reason\":\"tool_calls\"}]}\n\n".to_string()+DONE,
        "data: {\"choices\":[{\"delta\":{}},{\"delta\":{}}]}\n\n".to_string()+&close+DONE,
    ] {
        let result = Peer::new(200, &(start.clone()+&suffix)).await.stream(true).await;
        assert!(result.is_err() || result.as_ref().is_ok_and(|t| t.invalid.is_some() && t.calls.is_empty()), "{result:?}");
    }
    for other in [
        json!({"index":1,"id":"a","function":{"name":"list_dir","arguments":"{}"}}),
        json!({"index":0,"id":"b"}),
        json!({"index":1,"id":"b","function":{"arguments":"{}"}}),
        json!({"index":1,"function":{"name":"list_dir","arguments":"{}"}}),
        json!({"index":2,"id":"b","function":{"name":"list_dir","arguments":"{}"}}),
        json!({"index":1,"id":"b","type":"custom","function":{"name":"list_dir","arguments":"{}"}}),
        json!({"index":1,"id":"b","function":{"name":"write_file","arguments":r#"{"content":"private","path":"x","path":"y"}"#}}),
        json!({"index":1,"id":"b","function":{"name":"write_file","arguments":r#"{"content":"private","path":"x""#}}),
        json!({"index":1,"id":"b","function":{"name":"write_file","arguments":"x".repeat(65537)}}),
        json!({"index":u64::MAX,"id":"b"}),
    ] {
        let second = event(json!({"delta":{"tool_calls":[other]},"finish_reason":"tool_calls"}));
        let turn = Peer::new(200, &(start.clone() + &second + DONE))
            .await
            .stream(true)
            .await
            .unwrap();
        assert!(turn.calls.is_empty());
        assert!(!turn.invalid.unwrap().contains("private"));
        assert_eq!(turn.response_id, None);
    }
    assert!(Peer::new(200, &(start + &close + DONE))
        .await
        .stream(false)
        .await
        .is_err());
}

#[tokio::test]
async fn retry_signals_are_specific_and_omit_model_payloads() {
    for (code, detail, expected) in [
        (400,"model context permits at most 8192 total positions",Refusal::Context(8192,None)),
        (400,"requested context permits at most 4096 total positions (4000 input plus 256 reserved)",Refusal::Context(4096,Some(4000))),
        (429,"admission refused by CUDA stage 0 (400 required, 100 available), at most 65 total positions fit",Refusal::Capacity(65)),
        (429,"all slots occupied",Refusal::Busy),
    ] {
        let data = json!({"error":{"message":detail}}).to_string();
        assert_eq!(Peer::new(code,&data).await.stream(true).await.unwrap().refusal, Some(expected));
    }
    for (code, detail) in [
        (429, "retained stream limit reached"),
        (503, "worker exited"),
        (400, "private"),
        (429, "admission refused by host memory for document input"),
    ] {
        let data = json!({"error":{"message":detail}}).to_string();
        let error = Peer::new(code, &data).await.stream(true).await.unwrap_err();
        assert!(!error.contains(detail));
    }
    for detail in [
        "expected value at line 1 column 2",
        "invalid or duplicate parameter",
        "unknown function or malformed arguments",
    ] {
        let data = format!("data: {}\n\n", json!({"error":{"message":detail}}));
        let turn = Peer::new(200, &data).await.stream(true).await.unwrap();
        assert!(turn.calls.is_empty() && turn.invalid.is_some());
    }
    assert!(Peer::new(400, &"x".repeat(8193))
        .await
        .stream(true)
        .await
        .is_err());
}

#[tokio::test]
async fn preflight_and_dependency_failures_account_for_every_call() {
    let dir = Scratch::new();
    let (ui, _rx) = ui();
    use CallStatus::*;
    for (calls, expected) in [
        (
            vec![write("a", "probe"), write("b", "probe")],
            vec![Skipped, Invalid],
        ),
        (
            vec![
                write("a", "probe"),
                call("b", "write_file", json!({"path":"x"})),
            ],
            vec![Skipped, Invalid],
        ),
        (
            vec![
                write("a", "probe"),
                call("b", "bash_tool", json!({"command":"pwd"})),
            ],
            vec![Skipped, Invalid],
        ),
        (
            vec![
                call("a", "read_file", json!({"path":"missing"})),
                write("b", "probe"),
                call("c", "list_dir", json!({})),
            ],
            vec![Failed, Skipped, Completed],
        ),
    ] {
        let batch = dispatch_batch(calls, "", "", &mut Vec::new(), &mut dir.workspace(), &ui).await;
        assert_eq!(batch.statuses, expected);
        assert_eq!(batch.failed(), 2);
        assert_eq!(batch.messages.len(), expected.len() + 1);
        for (i, result) in batch.messages[1..].iter().enumerate() {
            assert_eq!(
                result["tool_call_id"],
                batch.messages[0]["tool_calls"][i]["id"]
            );
            assert_eq!(result["role"], "tool");
        }
        assert!(!dir.0.join("probe").exists());
    }
}

#[tokio::test]
async fn changed_files_can_be_verified_but_identical_effects_are_not_repeated() {
    let dir = Scratch::new();
    let (ui, _rx) = ui();
    fs::write(dir.0.join("probe"), "before").unwrap();
    let read = |id| call(id, "read_file", json!({"path":"probe"}));
    let mut signatures = Vec::new();
    let mut workspace = dir.workspace();
    let batch = dispatch_batch(
        vec![
            read("one"),
            read("two"),
            write("three", "probe"),
            read("four"),
        ],
        "",
        "",
        &mut signatures,
        &mut workspace,
        &ui,
    )
    .await;
    assert_eq!(batch.statuses, [CallStatus::Completed; 4]);
    assert_eq!(batch.messages[4]["content"], "1\ttest");
    let again = dispatch_batch(
        vec![write("different-id", "probe")],
        "",
        "",
        &mut signatures,
        &mut workspace,
        &ui,
    )
    .await;
    assert_eq!(again.statuses, [CallStatus::Invalid]);
}

#[tokio::test]
async fn stop_during_preview_preserves_first_result_and_skips_next_dispatch() {
    let dir = Scratch::new();
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let ui = Ui {
        tx,
        cancel: CancellationToken::new(),
    }
    .observe(None);
    let mut workspace = dir.workspace();
    let mut signatures = Vec::new();
    // Leave the one-slot UI queue full with the start event, forcing the
    // preview to wait after the first tool completes. Stop releases the wait.
    let future = dispatch_batch(
        vec![write("a", "one"), write("b", "two")],
        "",
        "",
        &mut signatures,
        &mut workspace,
        &ui,
    );
    tokio::pin!(future);
    tokio::select! {
        _ = &mut future => panic!("batch should be waiting for the preview"),
        _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("first write never arrived"),
        _ = async { while !dir.0.join("one").exists() { tokio::task::yield_now().await; } } => ui.cancel.cancel(),
    }
    let batch = future.await;
    assert_eq!(batch.statuses, [CallStatus::Completed, CallStatus::Skipped]);
    assert_eq!(batch.messages[2]["tool_call_id"], "b");
    assert!(!dir.0.join("two").exists());
}

#[tokio::test]
async fn successful_shell_effects_survive_unrelated_shell_calls() {
    if !crate::local::sandbox::available() {
        return;
    }
    let dir = Scratch::new();
    let (ui, _rx) = ui();
    let mut signatures = Vec::new();
    let mut workspace = dir.workspace();
    for (id, args, expected) in [
        (
            "a",
            json!({"command":"printf x >> visits"}),
            CallStatus::Completed,
        ),
        ("b", json!({"command":"true"}), CallStatus::Completed),
        (
            "c",
            json!({"command":"printf x >> visits","timeout":120,"cwd":"."}),
            CallStatus::Invalid,
        ),
    ] {
        let batch = dispatch_batch(
            vec![call(id, "bash", args)],
            "",
            "",
            &mut signatures,
            &mut workspace,
            &ui,
        )
        .await;
        assert_eq!(batch.statuses, [expected]);
        if id == "c" {
            let raw = batch.messages[0]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap();
            assert!(raw.contains("timeout"));
        }
    }
    assert_eq!(fs::read(dir.0.join("visits")).unwrap(), b"x");
}

#[tokio::test]
async fn a_failed_check_can_run_again_after_a_change_in_the_next_batch() {
    if !crate::local::sandbox::available() {
        return;
    }
    let dir = Scratch::new();
    let (ui, _rx) = ui();
    let mut signatures = Vec::new();
    let mut workspace = dir.workspace();
    // A fixed shell builtin checks this test's disposable relative path.
    let check = |id| call(id, "bash", json!({"command":"test -f probe"}));
    let before = dispatch_batch(
        vec![check("a")],
        "",
        "",
        &mut signatures,
        &mut workspace,
        &ui,
    )
    .await;
    assert_eq!(before.statuses, [CallStatus::Failed]);
    let after = dispatch_batch(
        vec![write("b", "probe"), check("c")],
        "",
        "",
        &mut signatures,
        &mut workspace,
        &ui,
    )
    .await;
    assert_eq!(after.statuses, [CallStatus::Completed; 2]);
}

#[tokio::test]
async fn prompt_progress_keeps_the_stream_live_without_creating_answer_text() {
    let progress = |n| {
        format!(
            "data: {}\n\n",
            json!({"id":"local-1","choices":[],"timings":{"prefill_processed":n,"prompt_n":50000,
                "vulkan":{"vendor_id":0x1002,"device_id":0x7360,"layers":17,"device_heap_bytes":7842038784_u64,
                    "launches":n,"evictions":0}}})
        )
    };
    let end = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"id":"local-1","choices":[{"delta":{"content":"O"}}],
            "timings":{"predicted_n":3,"predicted_per_second":17.56}}),
        json!({"id":"local-1","choices":[{"delta":{"content":"K"},"finish_reason":"stop"}],
            "usage":{"draconitic":{"cuda":{"weight_bytes":8589934592_u64,"expert_weight_bytes":4294967296_u64},
              "vulkan":{"vendor_id":0x1002,"device_id":0x7360,"layers":17,"device_heap_bytes":7842038784_u64}}}})
    );
    for (second, valid) in [(49152, true), (4096, false), (50001, false)] {
        let peer = Peer::new(200, &(progress(4096) + &progress(second) + &end)).await;
        let mut session = peer.session();
        session.info.prefill_progress = true;
        assert!(session
            .request(&[], false)
            .get("prefill_progress")
            .is_none());
        session.info.program_key = Some([1; 32]);
        let body = session.request(&[], false);
        assert_eq!(body["prefill_progress"], true);
        let (sink, events) = std::sync::mpsc::channel();
        let (tx, _rx) = stream_event_channel();
        let ui = Ui {
            tx,
            cancel: CancellationToken::new(),
        }
        .observe(Some(std::sync::Arc::new(move |e| sink.send(e).unwrap())));
        let mut answer = String::new();
        let result = session.stream_turn(&body, &ui, Some(&mut answer)).await;
        peer.task.await.unwrap();
        assert_eq!(result.is_ok(), valid);
        assert_eq!(answer, if valid { "OK" } else { "" });
        assert_eq!(
            events.try_recv().unwrap(),
            LocalActivity::Prefill {
                processed: 4096,
                total: 50000
            }
        );
        assert!(
            matches!(events.try_recv().unwrap(), LocalActivity::Accelerator {summary}
            if summary.contains("BC-160") && summary.contains("4096 dispatches · 0 weight evictions"))
        );
        if valid {
            let remaining: Vec<_> = events.try_iter().collect();
            assert!(remaining.contains(&LocalActivity::Decoding {
                generated: 4,
                decode_tenths: 176
            }));
            assert!(remaining.iter().any(|event| matches!(event, LocalActivity::Accelerator { summary }
                if summary.contains("8.0 GiB of weights") && summary.contains("4.0 GiB expert weights") && summary.contains("BC-160"))));
        }
    }
}

mod permissions {
    use super::*;
    use crate::local::{sandbox::Policy, AccessMode, AccessSettings, Decision, LocalAccess};
    use std::sync::Arc;

    fn settings(dir: &Scratch, mode: AccessMode) -> AccessSettings {
        AccessSettings {
            mode,
            workspace: Some(dir.0.clone()),
            ..Default::default()
        }
    }
    fn agent(settings: &AccessSettings) -> Workspace {
        let root = settings.workspace.clone().unwrap();
        let policy = Policy::for_session(&root.join("state"), settings).unwrap();
        Workspace::with_policy(root, Some(policy))
    }

    #[tokio::test]
    async fn session_authorizes_one_exact_action_in_one_chat_until_revoked() {
        let dir = Scratch::new();
        let settings = settings(&dir, AccessMode::Workspace);
        let mut workspace = agent(&settings);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let (tx, _rx) = stream_event_channel();
        let mut ui = Ui {
            tx,
            cancel: CancellationToken::new(),
        }
        .observe(Some(Arc::new(move |e| {
            if let LocalActivity::Approval(card) = e {
                let i = seen.fetch_add(1, Ordering::Relaxed);
                assert!(card.title.contains("Workspace"));
                assert!(card.detail.contains("probe"));
                assert!(card.decide(if i == 0 {
                    Decision::Session
                } else {
                    Decision::Deny
                }));
                assert!(!card.decide(Decision::Once));
            }
        })));
        ui.access = Some(LocalAccess::new(settings));
        let a = json!({"path":"probe","content":"test"});
        assert!(workspace.run("write_file", &a, &ui.cancel).await.error);
        workspace.authorize("write_file", &a, &ui).await.unwrap();
        assert!(workspace
            .authorize(
                "write_file",
                &json!({"path":"probe","content":"different"}),
                &ui
            )
            .await
            .is_err());
        let batch = dispatch_batch(
            vec![write("1", "probe")],
            "",
            "",
            &mut vec![],
            &mut workspace,
            &ui,
        )
        .await;
        assert_eq!(batch.statuses, [CallStatus::Completed]);
        assert_eq!(fs::read_to_string(dir.0.join("probe")).unwrap(), "test");
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        workspace.review_scope = "different chat or model".into();
        assert!(workspace.authorize("write_file", &a, &ui).await.is_err());
        workspace.review_scope.clear();
        ui.access.as_mut().unwrap().reset_grants();
        assert!(workspace.authorize("write_file", &a, &ui).await.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }

    #[tokio::test]
    async fn unanswered_denied_and_stopped_approvals_have_no_effect() {
        let dir = Scratch::new();
        let settings = settings(&dir, AccessMode::PcReview);
        let mut ws = agent(&settings);
        for i in 0..4 {
            let (tx, _rx) = stream_event_channel();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let mut ui = Ui { tx, cancel }.observe(Some(Arc::new(move |event| match event {
                LocalActivity::Approval(card) if i == 0 => assert!(card.decide(Decision::Deny)),
                LocalActivity::Approval(card) if i == 1 => {
                    stop.cancel();
                    card.decide(Decision::Once);
                }
                LocalActivity::ToolStarted { .. } => panic!("an unapproved tool started"),
                _ => {}
            })));
            if i != 3 {
                ui.access = Some(LocalAccess::new(settings.clone()))
            }
            let batch =
                dispatch_batch(vec![write("1", "probe")], "", "", &mut vec![], &mut ws, &ui).await;
            assert_eq!(batch.statuses, [CallStatus::Skipped]);
            assert!(!dir.0.join("probe").exists());
        }
    }

    #[tokio::test]
    async fn pc_review_consumes_a_one_time_command_grant() {
        let dir = Scratch::new();
        let other = Scratch::new();
        let settings = settings(&dir, AccessMode::PcReview);
        let mut ws = agent(&settings);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let (tx, _rx) = stream_event_channel();
        let mut ui = Ui {
            tx,
            cancel: CancellationToken::new(),
        }
        .observe(Some(Arc::new(move |event| {
            if let LocalActivity::Approval(card) = event {
                assert!(card.title.contains("PC Review"));
                assert!(card.detail.contains("printf ok"));
                assert!(card.decide(if seen.fetch_add(1, Ordering::Relaxed) == 0 {
                    Decision::Once
                } else {
                    Decision::Deny
                }));
            }
        })));
        ui.access = Some(LocalAccess::new(settings));
        let file = other.0.join("output");
        let cmd = json!({"command":format!("printf ok >> '{}'",file.display())});
        ws.authorize("bash", &cmd, &ui).await.unwrap();
        assert!(!ws.run("bash", &cmd, &ui.cancel).await.error);
        assert!(ws.run("bash", &cmd, &ui.cancel).await.error);
        assert!(ws.authorize("bash", &cmd, &ui).await.is_err());
        assert!(ws.run("bash", &cmd, &ui.cancel).await.error);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(fs::read_to_string(file).unwrap(), "ok");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn workspace_network_switch_controls_loopback() {
        if !crate::local::sandbox::available() {
            return;
        }
        let dir = Scratch::new();
        let mut access = settings(&dir, AccessMode::WorkspaceAuto);
        let cancel = CancellationToken::new();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let cmd = json!({"command":format!("printf ok > /dev/tcp/127.0.0.1/{port}")});
        assert!(agent(&access).run("bash", &cmd, &cancel).await.error);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        access.network = true;
        let result = agent(&access).run("bash", &cmd, &cancel).await;
        assert!(!result.error, "{}", result.text);
        let (mut client, _) = listener.accept().unwrap();
        let mut data = [0; 2];
        std::io::Read::read_exact(&mut client, &mut data).unwrap();
        assert_eq!(&data, b"ok");
    }

    #[tokio::test]
    async fn inspect_read_roots_and_host_access_are_independent() {
        let dir = Scratch::new();
        let extra = Scratch::new();
        let other = Scratch::new();
        let mut inspect = settings(&dir, AccessMode::Inspect);
        inspect.read.push(extra.0.clone());
        let cancel = CancellationToken::new();
        let mut ws = agent(&inspect);
        let file = extra.0.join("note");
        fs::write(&file, "test").unwrap();
        assert!(
            !ws.run("read_file", &json!({"path":file}), &cancel)
                .await
                .error
        );
        assert!(
            ws.run(
                "write_file",
                &json!({"path":"note","content":"no"}),
                &cancel
            )
            .await
            .error
        );
        assert!(
            ws.run("bash", &json!({"command":"true"}), &cancel)
                .await
                .error
        );
        assert!(
            ws.run("list_dir", &json!({"path":other.0}), &cancel)
                .await
                .error
        );
        let outside = other.0.join("outside");
        let command = json!({"command":format!("printf ok > '{}'",outside.display())});
        let mut restricted = agent(&settings(&dir, AccessMode::WorkspaceAuto));
        assert!(restricted.run("bash", &command, &cancel).await.error);
        assert!(!outside.exists());
        let mut host = agent(&settings(&dir, AccessMode::FullPc));
        assert!(!host.run("bash", &command, &cancel).await.error);
        assert_eq!(fs::read_to_string(outside).unwrap(), "ok");
        assert!(
            !host
                .run(
                    "write_file",
                    &json!({"path":other.0.join("answer"),"content":"yes"}),
                    &cancel
                )
                .await
                .error
        );
    }

    #[tokio::test]
    async fn file_and_shell_share_the_same_extra_project_boundaries() {
        let primary = Scratch::new();
        let output = Scratch::new();
        let input = Scratch::new();
        let mut access = settings(&primary, AccessMode::WorkspaceAuto);
        access.write.push(output.0.clone());
        access.read.push(input.0.clone());
        let mut ws = agent(&access);
        let stop = CancellationToken::new();
        let source = input.0.join("input");
        let target = output.0.join("output");
        fs::write(&source, "data").unwrap();
        for (path, error) in [(&target, false), (&source, true)] {
            let call = json!({"path":path,"content":"initial"});
            assert_eq!(ws.run("write_file", &call, &stop).await.error, error);
        }
        if crate::local::sandbox::available() {
            let cmd =
                json!({"command": format!("cat '{}' > '{}'",source.display(),target.display())});
            let result = ws.run("bash", &cmd, &stop).await;
            assert!(!result.error, "{}", result.text);
            assert_eq!(fs::read_to_string(&target).unwrap(), "data");
            let cmd = json!({"command": format!("echo wrong > '{}'",source.display())});
            assert!(ws.run("bash", &cmd, &stop).await.error);
        }
        assert_eq!(fs::read_to_string(&source).unwrap(), "data");
        let state = primary.0.join("state");
        access.read.push(output.0.clone());
        assert!(Policy::for_session(&state, &access).is_err());
        access.read.pop();
        access.mode = AccessMode::Inspect;
        let policy = Policy::for_session(&state, &access).unwrap();
        assert!(policy.readable(&target).is_err());
        assert!(policy.writable(&target).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_and_parent_do_not_escape_or_change_an_approved_target() {
        use std::os::unix::fs::symlink;
        let dir = Scratch::new();
        let other = Scratch::new();
        fs::create_dir(other.0.join("sub")).unwrap();
        symlink(other.0.join("sub"), dir.0.join("link")).unwrap();
        let mut ws = agent(&settings(&dir, AccessMode::WorkspaceAuto));
        let args = json!({"path":"link/../outside","content":"never"});
        assert!(
            ws.run("write_file", &args, &CancellationToken::new())
                .await
                .error
        );
        assert!(!other.0.join("outside").exists());
        let review = settings(&dir, AccessMode::PcReview);
        let mut ws = agent(&review);
        let (tx, _rx) = stream_event_channel();
        let mut ui = Ui {
            tx,
            cancel: CancellationToken::new(),
        }
        .observe(Some(Arc::new(|event| {
            if let LocalActivity::Approval(card) = event {
                card.decide(Decision::Once);
            }
        })));
        ui.access = Some(LocalAccess::new(review));
        ws.authorize("write_file", &args, &ui).await.unwrap();
        fs::remove_file(dir.0.join("link")).unwrap();
        fs::create_dir(dir.0.join("link")).unwrap();
        assert!(ws.run("write_file", &args, &ui.cancel).await.error);
        assert!(!dir.0.join("outside").exists());
    }
}
