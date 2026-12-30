//! Private fixture and loopback peer. No installed history or real model.
//! One turn runs a command, which needs the Linux sandbox.
#![cfg(target_os = "linux")]

use consilium_backend::{
    Backend, CancellationToken, Message, RequestEvent, StoredMessage, StoredSession, StreamEvent,
    INTERRUPTED,
};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const MODEL: &str = "Qwen4-turn-fixture";
const WAIT: Duration = Duration::from_secs(20);
const SSE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

fn next_chat(server: &TcpListener) -> (TcpStream, Value) {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "no local chat request");
        let Ok((mut peer, _)) = server.accept() else {
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        peer.set_nonblocking(false).unwrap();
        peer.set_read_timeout(Some(WAIT)).unwrap();
        let mut input = BufReader::new(&peer);
        let mut lines = input.by_ref().lines().map_while(Result::ok);
        // A probe that gave up before it was accepted.
        let Some(first) = lines.next() else {
            continue;
        };
        let headers: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
        let response = match first.split_whitespace().nth(1).unwrap() {
            "/v1/models" => json!({"data":[{"id":MODEL}]}),
            "/v1/engine" => json!({"context_tokens":65536}),
            "/v1/chat/completions" => {
                let len = headers
                    .iter()
                    .find_map(|line| {
                        let (key, val) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| val.trim().parse().unwrap())
                    })
                    .unwrap();
                let mut data = vec![0; len];
                input.read_exact(&mut data).unwrap();
                return (peer, serde_json::from_slice(&data).unwrap());
            }
            other => panic!("unexpected route {other}"),
        };
        write!(
            peer,
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{response}"
        )
        .unwrap();
    }
}

fn finish(mut peer: TcpStream, events: &[Value]) {
    write!(peer, "{SSE}").unwrap();
    for choice in events {
        writeln!(peer, "data: {}\n", json!({"choices":[choice]})).unwrap();
    }
    write!(peer, "data: [DONE]\n\n").unwrap();
}

#[derive(Debug, PartialEq)]
enum End {
    Stopped,
    Answered,
    Empty,
    Limited,
    NoProgress,
}

fn receive(rx: &Receiver<RequestEvent>, id: &str, expected: End) -> String {
    let mut answer = String::new();
    let mut end = End::Stopped;
    loop {
        match rx.recv_timeout(WAIT).unwrap() {
            RequestEvent::Chat { event, .. } => match event {
                StreamEvent::Token(text) => answer.push_str(&text),
                StreamEvent::Finished => end = End::Answered,
                StreamEvent::Thought(_) => (),
                StreamEvent::Error(e) if e.contains("without returning answer text") => {
                    end = End::Empty
                }
                StreamEvent::Error(e) if e.contains("output limit") => end = End::Limited,
                StreamEvent::Error(e) if e.contains("Three batches") => end = End::NoProgress,
                StreamEvent::Error(e) => panic!("local error {e}"),
            },
            RequestEvent::Status(done) => {
                assert_eq!(done.request_id, id);
                assert_eq!(done.stopped, expected == End::Stopped);
                assert_eq!(end, expected);
                return answer;
            }
        }
    }
}

#[test]
fn stop_during_a_followup_preserves_the_completed_tool_turn() {
    // This integration test is a dedicated process. Never load a user's
    // local server record or allow a real model to choose a tool.
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("turns-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"] {
        env::set_var(key, &home);
    }
    let workspace = home.join("workspace");
    fs::create_dir(&workspace).unwrap();
    env::set_var("CONSILIUM_LOCAL_WORKSPACE", &workspace);
    env::set_var("CONSILIUM_MODEL_DIRS", home.join("models"));
    env::remove_var("CONSILIUM_ENV_FILE");
    env::set_var("CONSILIUM_LOCAL_ENGINE", "/usr/bin/false");
    env::set_var("CONSILIUM_ROUTING_PROFILE", "manual");
    env::set_var("CONSILIUM_DEFAULT_PROVIDER", "local");
    env::set_var("CONSILIUM_LOCAL_INSTRUCTIONS", "Prefer exact units.");
    fs::write(workspace.join("probe.txt"), "Crème € 🌏\n").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    env::set_var("CONSILIUM_LOCAL_ENDPOINTS", &base);
    let (tx, rx) = mpsc::channel();
    let late = CancellationToken::new();
    let after_finish = late.clone();
    let backend = Backend::new_scoped(move |e| {
        if matches!(&e, RequestEvent::Chat { request_id, event: StreamEvent::Finished } if request_id == "last")
        {
            // Stop exactly between the terminal stream event and slot release.
            after_finish.cancel();
        }
        tx.send(e).unwrap();
    });
    backend.set_provider("local").unwrap();
    assert!(backend
        .local_instructions("/instructions", false)
        .unwrap()
        .contains("Prefer exact units."));
    backend
        .local_instructions("/instructions clear", false)
        .unwrap();
    backend.set_model(&format!("{base}#{MODEL}")).unwrap();
    let message = |role: &str, content: &str| Message {
        role: role.into(),
        content: content.into(),
    };
    let mut history = vec![message("user", "Read the fixture.")];
    let early = CancellationToken::new();
    early.cancel();
    backend
        .send_chat(
            "early".into(),
            history.clone(),
            vec![],
            true,
            Some("chat".into()),
            early,
        )
        .unwrap();
    assert_eq!(receive(&rx, "early", End::Stopped), "");
    backend
        .send_message("one".into(), history.clone(), vec![], true)
        .unwrap();
    let (peer, body) = next_chat(&server);
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["parallel_tool_calls"], true);
    finish(
        peer,
        &[
            json!({"delta":{"reasoning_content":"checking","tool_calls":[{"id":"read-1","index":0,
               "type":"function","function":{"name":"read_","arguments":"{\"path\":\"pr"}}]}}),
            json!({"delta":{"tool_calls":[{"index":0,"function":{"name":"file",
               "arguments":"obe.txt\",\"limit\":1}"}}]},"finish_reason":"tool_calls"}),
        ],
    );
    let (peer, body) = next_chat(&server);
    let mut wire = body["messages"].as_array().unwrap().clone();
    assert_eq!(wire[2]["reasoning_content"], "checking");
    assert_eq!(
        wire[2]["tool_calls"][0]["function"],
        json!({"name":"read_file",
        "arguments":"{\"limit\":1,\"path\":\"probe.txt\"}"})
    );
    assert_eq!(
        wire[3],
        json!({"role":"tool","tool_call_id":"read-1","name":"read_file",
                               "content":"1\tCrème € 🌏\n"})
    );
    let reply = json!({"delta":{"content":"OK"},"finish_reason":"stop"});
    finish(peer, std::slice::from_ref(&reply));
    assert_eq!(receive(&rx, "one", End::Answered), "OK");
    history.push(message("assistant", "OK"));
    history.push(message("user", "Continue."));
    wire.push(json!({"role":"assistant","content":"OK","reasoning_content":""}));
    wire.push(json!({"role":"user","content":"Continue."}));

    let mut failures = Vec::new();
    for step in ["stream", "headers", "error-body", "retry"] {
        let token = CancellationToken::new();
        backend
            .send_chat(
                step.into(),
                history.clone(),
                vec![],
                true,
                None,
                token.clone(),
            )
            .unwrap();
        let (mut peer, body) = next_chat(&server);
        if body["messages"].as_array() != Some(&wire) {
            failures.push(format!("lost completed history at {step}"));
        }
        match step {
            "stream" => {
                let partial = json!({"choices":[{"delta":{"content":"partial"}}]});
                write!(peer, "{SSE}data: {partial}\n\n").unwrap();
                while !matches!(
                    rx.recv_timeout(WAIT).unwrap(),
                    RequestEvent::Chat {
                        event: StreamEvent::Token(_),
                        ..
                    }
                ) {}
            }
            "headers" => (),
            "error-body" => {
                write!(peer, "HTTP/1.1 503 Loading\r\nContent-Length: 100\r\n\r\n").unwrap()
            }
            _ => {
                finish(peer, std::slice::from_ref(&reply));
                assert_eq!(receive(&rx, step, End::Answered), "OK");
                break;
            }
        }
        let stop = backend.clone();
        let cancel = thread::spawn(move || {
            if step == "stream" {
                token.cancel();
            } else {
                stop.cancel().unwrap();
            }
        });
        // Hold the socket open until the client closes it. Always release
        // it on timeout so a regression cannot hang the remaining checks.
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        if !matches!(peer.read(&mut [0]), Ok(0)) {
            failures.push(format!("did not stop at {step}"));
        }
        drop(peer);
        cancel.join().unwrap();
        assert_eq!(receive(&rx, step, End::Stopped), "");
    }
    // An empty completion is rejected by the desktop. Retrying the same
    // transcript should still preserve its preceding successful round.
    history.push(message("assistant", "OK"));
    history.push(message("user", "One more."));
    backend
        .send_message("empty".into(), history.clone(), vec![], true)
        .unwrap();
    let (peer, before) = next_chat(&server);
    finish(peer, &[json!({"delta":{},"finish_reason":"stop"})]);
    assert_eq!(receive(&rx, "empty", End::Empty), "");
    backend
        .send_message("again".into(), history.clone(), vec![], true)
        .unwrap();
    let (peer, after) = next_chat(&server);
    if before["messages"] != after["messages"] {
        failures.push("lost completed history after an empty response".into());
    }
    // A whitespace token can stream, but it cannot settle an action or
    // erase the previous complete round. The desktop restores this draft.
    finish(
        peer,
        &[
            json!({"delta":{"content":" ", "reasoning_content":"still here"},
                          "finish_reason":"stop"}),
        ],
    );
    assert_eq!(receive(&rx, "again", End::Empty), " ");
    backend
        .send_chat("last".into(), history, vec![], true, None, late.clone())
        .unwrap();
    let (peer, body) = next_chat(&server);
    if before["messages"] != body["messages"] {
        failures.push("lost the completed history after whitespace".into());
    }
    finish(peer, &[reply]);
    assert_eq!(receive(&rx, "last", End::Answered), "OK");
    assert!(late.is_cancelled());

    // Stop after a real, non-idempotent append but before any answer. A
    // freshly constructed backend has no access to the old process memory.
    let history = vec![message("user", "Record one visit.")];
    let dispatch = |id: &str| {
        json!({"delta":{"tool_calls":[{"index":0,"id":id,"type":"function",
        "function":{"name":"bash","arguments":"{\"command\":\"printf x >> visits\"}"}}]},"finish_reason":"tool_calls"})
    };
    let cancel = CancellationToken::new();
    backend
        .send_chat(
            "before".into(),
            history.clone(),
            vec![],
            true,
            Some("receipt".into()),
            cancel.clone(),
        )
        .unwrap();
    let (peer, _) = next_chat(&server);
    finish(peer, &[dispatch("old-id")]);
    let (peer, _) = next_chat(&server);
    assert_eq!(fs::read(workspace.join("visits")).unwrap(), b"x");
    cancel.cancel();
    assert_eq!(receive(&rx, "before", End::Stopped), "");
    drop(peer);
    drop(backend);

    let reopen = || {
        let (tx, rx) = mpsc::channel();
        let backend = Backend::new_scoped(move |e| tx.send(e).unwrap());
        backend.set_provider("local").unwrap();
        backend.set_model(&format!("{base}#{MODEL}")).unwrap();
        (backend, rx)
    };
    let (backend, rx) = reopen();
    backend
        .send_chat(
            "after".into(),
            history.clone(),
            vec![],
            true,
            Some("receipt".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, body) = next_chat(&server);
    let notice = body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(notice.contains("Bash completed") && !notice.contains("visits"));
    let mut retry = dispatch("new-id");
    retry["delta"]["tool_calls"][0]["function"]["arguments"] =
        json!(r#"{"command":"printf x >> visits","timeout":120,"cwd":"."}"#);
    finish(peer, &[retry]);
    let (peer, body) = next_chat(&server);
    let result = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["tool_call_id"], "new-id");
    assert!(result["content"].as_str().unwrap().starts_with("Not run:"));
    assert_eq!(fs::read(workspace.join("visits")).unwrap(), b"x");
    finish(
        peer,
        &[json!({"delta":{"content":"Verified."},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&rx, "after", End::Answered), "Verified.");
    assert!(backend.local_context("different", true).is_err());
    assert!(backend.local_context("different", false).is_err());
    let report = backend.local_context("receipt", false).unwrap();
    assert!(report.starts_with("Local context") && !report.contains("visits"));
    assert!(backend
        .local_tool_results("other", &history)
        .unwrap()
        .is_empty());
    assert!(backend
        .local_tool_results("receipt", &[])
        .unwrap()
        .is_empty());
    assert!(backend.local_context("receipt", true).is_ok());
    // Returning an answer is not an acknowledgement by the desktop. A
    // crash before the atomic transcript save still needs replay protection.
    assert_eq!(
        fs::read_dir(home.join("grok-chat/local-actions"))
            .unwrap()
            .count(),
        1
    );
    backend
        .save_session(StoredSession {
            id: "receipt".into(),
            title: "action test".into(),
            updated_ms: 0,
            grok_session: None,
            runtime: None,
            messages: [("user", "Record one visit."), ("assistant", "Verified.")]
                .into_iter()
                .map(|(role, text)| StoredMessage {
                    math: None,
                    stats: None,
                    role: role.into(),
                    content: text.into(),
                    thinking: None,
                    attachments: vec![],
                })
                .collect(),
        })
        .unwrap();
    assert_eq!(
        fs::read_dir(home.join("grok-chat/local-actions"))
            .unwrap()
            .count(),
        0
    );
    // Stop with delivered text. The app keeps that answer and appends a
    // new user turn. A restarted backend must still recognize the action.
    let mut partial = vec![message("user", "Record a second visit.")];
    let cancel = CancellationToken::new();
    backend
        .send_chat(
            "partial".into(),
            partial.clone(),
            vec![],
            true,
            Some("receipt".into()),
            cancel.clone(),
        )
        .unwrap();
    let (peer, _) = next_chat(&server);
    finish(peer, &[dispatch("second-append")]);
    let (mut peer, _) = next_chat(&server);
    assert_eq!(fs::read(workspace.join("visits")).unwrap(), b"xx");
    let chunk = json!({"choices":[{"delta":{"content":"Recorded"}}]});
    write!(peer, "{SSE}data: {chunk}\n\n").unwrap();
    let text = loop {
        if let RequestEvent::Chat {
            event: StreamEvent::Token(t),
            ..
        } = rx.recv_timeout(WAIT).unwrap()
        {
            break t;
        }
    };
    cancel.cancel();
    assert_eq!(receive(&rx, "partial", End::Stopped), "");
    drop(peer);

    partial.push(message("assistant", &format!(
        "{text}{INTERRUPTED}You stopped this reply. Tools may have made changes. Check them before continuing."
    )));
    // The native Undo window must restore the interruption guard as well
    // as the visible transcript, even after a subsequent process restart.
    let mut saved = backend.load_session("receipt").unwrap();
    saved.messages = partial
        .iter()
        .map(|m| StoredMessage {
            math: None,
            stats: None,
            role: m.role.clone(),
            content: m.content.clone(),
            thinking: None,
            attachments: vec![],
        })
        .collect();
    backend.save_session(saved).unwrap();
    let deleted = backend.delete_for_undo("receipt").unwrap();
    assert!(backend.load_session("receipt").is_err());
    backend.undo_delete(deleted).unwrap();
    drop(backend);
    partial.push(message("user", "Verifica lo que ya se hizo y continúa."));
    let (backend, rx) = reopen();
    backend
        .send_chat(
            "continued".into(),
            partial,
            vec![],
            true,
            Some("receipt".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, request) = next_chat(&server);
    finish(peer, &[dispatch("attempted-replay")]);
    let (peer, body) = next_chat(&server);
    let result = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["tool_call_id"], "attempted-replay");
    let visits = fs::read(workspace.join("visits")).unwrap();
    finish(
        peer,
        &[json!({"delta":{"content":"Verified."},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&rx, "continued", End::Answered), "Verified.");
    // A tool preamble alone cannot turn an empty last step into success.
    backend
        .send_chat(
            "empty-final".into(),
            vec![message("user", "Record a final visit.")],
            vec![],
            true,
            Some("last-check".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, _) = next_chat(&server);
    let mut narrated = dispatch("narrated");
    narrated["delta"]["content"] = json!("Checking.");
    finish(peer, &[narrated]);
    let (peer, _) = next_chat(&server);
    finish(peer, &[json!({"delta":{},"finish_reason":"stop"})]);
    assert_eq!(receive(&rx, "empty-final", End::Empty), "Checking.\n\n");
    assert_eq!(fs::read(workspace.join("visits")).unwrap(), b"xxx");
    assert_eq!(
        fs::read_dir(home.join("grok-chat/local-actions"))
            .unwrap()
            .count(),
        2
    );
    // Length-truncated prose after a real append is an interruption. Keep
    // only settled results for the marked continuation, then try the same
    // effect again under another ID after a second interruption and restart.
    let mut limited = vec![message("user", "Record one visit in this other chat.")];
    let send = |backend: &Backend, id: &str, input: &[Message]| {
        backend
            .send_chat(
                id.into(),
                input.to_vec(),
                vec![],
                true,
                Some("limit".into()),
                CancellationToken::new(),
            )
            .unwrap();
    };
    send(&backend, "limit", &limited);
    let (peer, _) = next_chat(&server);
    finish(peer, &[dispatch("once-only")]);
    let (peer, _) = next_chat(&server);
    finish(
        peer,
        &[json!({"delta":{"content":"Part"},"finish_reason":"length"})],
    );
    assert_eq!(receive(&rx, "limit", End::Limited), "Part");
    limited.push(message(
        "assistant",
        &format!("Part{INTERRUPTED}Output limit."),
    ));
    backend
        .save_session(StoredSession {
            id: "limit".into(),
            title: "budget".into(),
            updated_ms: 0,
            grok_session: None,
            runtime: None,
            messages: limited
                .iter()
                .map(|m| StoredMessage {
                    math: None,
                    stats: None,
                    role: m.role.clone(),
                    content: m.content.clone(),
                    thinking: None,
                    attachments: vec![],
                })
                .collect(),
        })
        .unwrap();
    limited.push(message("user", "Check and continue."));
    send(&backend, "in-process", &limited);
    let (mut peer, body) = next_chat(&server);
    let history = body["messages"].as_array().unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|m| m["tool_call_id"] == "once-only")
            .count(),
        1
    );
    assert!(history.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Bash completed"));
    for i in 0..3 {
        let missing = json!({"delta":{"tool_calls":[{"index":0, "id":format!("miss-{i}"),
            "type":"function","function":{"name":"read_file",
                "arguments":json!({"path":format!("absent-{i}")}).to_string()}}]},
            "finish_reason":"tool_calls"});
        finish(peer, &[missing]);
        // The last failure returns to the draft. User explicitly resends.
        if i == 2 {
            assert_eq!(receive(&rx, "in-process", End::NoProgress), "");
            send(&backend, "retry-failures", &limited);
        }
        let (next, body) = next_chat(&server);
        assert!(body["messages"].to_string().contains("once-only"));
        assert!(body["messages"].to_string().contains(&format!("miss-{i}")));
        peer = next;
    }
    backend.cancel().unwrap();
    assert_eq!(receive(&rx, "retry-failures", End::Stopped), "");
    drop(peer);
    drop(backend);
    let (backend, rx) = reopen();
    send(&backend, "after-limit", &limited);
    let (peer, body) = next_chat(&server);
    assert!(body["messages"].to_string().contains("Bash completed"));
    assert!(!body["messages"].to_string().contains("once-only"));
    finish(peer, &[dispatch("dup-limit")]);
    let (peer, body) = next_chat(&server);
    assert!(
        body["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .starts_with("Not run:")
    );
    finish(
        peer,
        &[json!({"delta":{"content":"OK"},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&rx, "after-limit", End::Answered), "OK");
    assert_eq!(fs::read(workspace.join("visits")).unwrap(), b"xxxx");

    // The native window sees live text, and only a successful completion
    // classifies the tool preamble. Never parse words as a boundary.
    let preview = backend
        .local_instructions("/instructions set Use metric units.", true)
        .unwrap();
    assert!(preview.contains("Use metric units."));
    assert!(backend
        .local_instructions(&format!("/instructions set {}", "a".repeat(1025)), true)
        .is_err());
    let mut exchange = vec![message("user", "Check 7*6.")];
    backend
        .send_chat(
            "calc".into(),
            exchange.clone(),
            vec![],
            true,
            Some("probe".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, body) = next_chat(&server);
    assert!(body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .ends_with("Use metric units."));
    assert!(body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "calculate"));
    finish(
        peer,
        &[
            json!({"delta":{"content":"Calculating 🌍."}}),
            json!({"delta":{"tool_calls":[{"index":0,"id":"calc-1",
           "type":"function","function":{"name":"calculate","arguments":"{\"expressions\":\"7*6\"}"}}]},"finish_reason":"tool_calls"}),
        ],
    );
    let (peer, body) = next_chat(&server);
    assert_eq!(body["messages"][3]["content"], "7*6 = 42");
    finish(
        peer,
        &[json!({"delta":{"content":"7*6 = 43"},"finish_reason":"stop"})],
    );
    let mut streamed = String::new();
    loop {
        match rx.recv_timeout(WAIT).unwrap() {
            RequestEvent::Chat {
                event: StreamEvent::Token(text),
                ..
            } => streamed.push_str(&text),
            RequestEvent::Chat {
                event: StreamEvent::Error(e),
                ..
            } => panic!("{e}"),
            RequestEvent::Chat { .. } => (),
            RequestEvent::Status(done) => {
                assert!(!done.stopped);
                assert_eq!(
                    done.local.separate_progress(&mut streamed).as_deref(),
                    Some("Calculating 🌍.\n\n")
                );
                assert_eq!(streamed, "7*6 = 43");
                let check = done.local.check.unwrap();
                assert!(check.mismatch && check.text.contains("42"), "{check:?}");
                break;
            }
        }
    }
    exchange.push(message("assistant", &streamed));
    let results = backend.local_tool_results("probe", &exchange[..1]).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["tool_call_id"], "calc-1");
    assert_eq!(results[0]["status"], "completed");
    assert_eq!(results[0]["content"], "7*6 = 42");
    assert_eq!(results[0].as_object().unwrap().len(), 4);
    exchange.push(message("user", "One more."));
    assert!(!backend
        .local_instructions("/instructions clear", true)
        .unwrap()
        .contains("Use metric units."));
    backend
        .send_chat(
            "next".into(),
            exchange,
            vec![],
            true,
            Some("probe".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, body) = next_chat(&server);
    assert_eq!(body["messages"][3]["content"], "7*6 = 42");
    assert_eq!(body["messages"][4]["content"], "7*6 = 43");
    assert!(!body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "calculate"));
    let sent = body["messages"].to_string();
    assert!(!sent.contains("Use metric units.") && !sent.contains("Mismatch"));
    finish(
        peer,
        &[json!({"delta":{"content":"Done."},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&rx, "next", End::Answered), "Done.");
    // The optional checker lives outside the isolated test home.
    if env::var_os("CONSILIUM_SYMBOLIC_DIR").is_some() {
        symbolic_turns(&backend, &server, &rx);
    }
    drop(backend);
    monitored_activity(&server, &base, &workspace);
    fs::remove_dir_all(home).unwrap();
    assert_eq!(visits, b"xx");
    assert!(request["messages"].to_string().contains("Bash completed"));
    assert!(result["content"].as_str().unwrap().starts_with("Not run:"));
    assert!(failures.is_empty(), "{failures:?}");
}

fn monitored_activity(server: &TcpListener, base: &str, home: &Path) {
    use consilium_backend::LocalActivity::*;
    fs::write(home.join("detail.txt"), "private observation\n".repeat(300)).unwrap();
    let (tx, events) = mpsc::channel();
    let (activity, reports) = mpsc::channel();
    let backend = Backend::new_monitored(
        move |event| tx.send(event).unwrap(),
        move |id, event| activity.send((id, event)).unwrap(),
    );
    backend.set_provider("local").unwrap();
    let model_id = format!("{base}#{MODEL}");
    backend.set_model(&model_id).unwrap();
    let message = |role: &str, content: String| Message {
        role: role.into(),
        content,
    };
    backend
        .send_chat(
            "first".into(),
            vec![
                message("user", "Earlier".into()),
                message("assistant", "old ".repeat(10000)),
                message("user", "Check the files.".into()),
            ],
            vec![],
            true,
            Some("monitor".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (mut peer, earlier) = next_chat(server);
    let refusal = json!({"error":{"message":"requested context permits at most 8192 total positions (15000 input plus 4096 reserved)"}});
    write!(
        peer,
        "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n{refusal}"
    )
    .unwrap();
    drop(peer);
    let (mut peer, retry) = next_chat(server);
    assert!(retry["messages"].to_string().len() < earlier["messages"].to_string().len());
    let thought = "\n▸ pretend_action · only model reasoning\n";
    let call = |i, path| {
        json!({"index":i,"id":format!("test-{i}"),"type":"function",
        "function":{"name":"read_file","arguments":json!({"path":path}).to_string()}})
    };
    let turn = json!({"choices":[{"delta":{"reasoning_content":thought,
        "tool_calls":[call(0,"detail.txt"),call(1,"missing.txt")]},"finish_reason":"tool_calls"}]});
    let usage = json!({"choices":[],"usage":{"prompt_tokens":450,"completion_tokens":32,
        "prompt_tokens_details":{"cached_tokens":30},"completion_tokens_details":{"reasoning_tokens":8}}});
    write!(
        peer,
        "{SSE}data: {turn}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
    )
    .unwrap();
    drop(peer);
    let (peer, next) = next_chat(server);
    assert!(next["messages"].to_string().contains("private observation"));
    finish(
        peer,
        &[json!({"delta":{"content":"Ready."},"finish_reason":"stop"})],
    );
    let mut reasoning = String::new();
    let mut answer = String::new();
    loop {
        match events.recv_timeout(WAIT).unwrap() {
            RequestEvent::Chat { request_id, event } => {
                assert_eq!(request_id, "first");
                match event {
                    StreamEvent::Thought(text) => reasoning.push_str(&text),
                    StreamEvent::Token(text) => answer.push_str(&text),
                    StreamEvent::Error(e) => panic!("{e}"),
                    StreamEvent::Finished => (),
                }
            }
            RequestEvent::Status(end) => {
                assert_eq!(end.request_id, "first");
                break;
            }
        }
    }
    assert_eq!(reasoning, thought);
    assert_eq!(answer, "Ready.");
    let mut previews = String::new();
    let mut phases = Vec::new();
    for (id, event) in reports.try_iter() {
        assert_eq!(id, "first");
        match event {
            Preview(text) => previews.push_str(&text),
            other => phases.push(other),
        }
    }
    assert!(previews.contains("refused admission") && previews.contains("detail.txt"));
    assert!(previews.contains("private observation") && !previews.contains(thought));
    assert!(
        matches!(phases.as_slice(), [
        Resolving, Ready {model_id: id, profile:"Qwen 4",window:65536,reported:Some(65536)},
        Preflight {window:65536}, Generating {window:65536,..},
        Measured {prompt:15000}, Preflight {window:8192},
        Compacting {before_bytes: a}, Compacted {before_bytes:b, after_bytes:c},
        Generating {window:8192,output_limit},
        Usage {prompt:Some(450),cached:Some(30),output:Some(32),reasoning:Some(8),..},
        ToolStarted {name:"read_file"}, ToolFinished {name:"read_file",success:true,skipped:false},
        ToolStarted {name:"read_file"}, ToolFinished {name:"read_file",success:false,skipped:false},
        Preflight {window:8192}, Generating {window:8192,..}, ContextRetained,
    ] if id == &model_id && a == b && b > c && retry["max_tokens"] == *output_limit),
        "{phases:?}"
    );
    assert!(backend.compact_context("unrelated").is_err());
    let (before, after) = backend.compact_context("monitor").unwrap().unwrap();
    assert!(after < before);
    assert_eq!(backend.compact_context("monitor").unwrap(), None);
    assert!(backend
        .local_context("monitor", true)
        .unwrap()
        .contains("already compact"));

    backend
        .send_chat(
            "second".into(),
            vec![message("user", "Hello".into())],
            vec![],
            false,
            Some("other".into()),
            CancellationToken::new(),
        )
        .unwrap();
    let (peer, _) = next_chat(server);
    finish(
        peer,
        &[json!({"delta":{"content":"Hi."},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&events, "second", End::Answered), "Hi.");
    assert_eq!(reports.try_recv().unwrap(), ("second".into(), Resolving));
    assert!(reports.try_iter().all(|(id, _)| id == "second"));

    // The first turn can commit a tool result before any text establishes
    // transcript ownership. A retry must see it, but a new chat must not.
    backend.new_session().unwrap();
    let ask = |id: &str| {
        backend
            .send_chat(
                id.into(),
                vec![message("user", "Read the fixture.".into())],
                vec![],
                true,
                Some("interrupted".into()),
                CancellationToken::new(),
            )
            .unwrap();
        next_chat(server)
    };
    let (peer, _) = ask("no-prose");
    finish(
        peer,
        &[json!({"delta":{"tool_calls":[call(0, "detail.txt")]},"finish_reason":"tool_calls"})],
    );
    let (pending, first) = next_chat(server);
    assert!(first["messages"]
        .to_string()
        .contains("private observation"));
    backend.cancel().unwrap();
    drop(pending);
    assert_eq!(receive(&events, "no-prose", End::Stopped), "");
    assert!(reports
        .try_iter()
        .any(|(_, event)| event == ContextRetained));
    assert!(backend.local_context("interrupted", false).is_ok());
    let (peer, retry) = ask("restore");
    assert!(
        retry["messages"]
            .to_string()
            .contains("private observation"),
        "first-turn tool result lost during Retry"
    );
    finish(
        peer,
        &[json!({"delta":{"content":"Restored."},"finish_reason":"stop"})],
    );
    assert_eq!(receive(&events, "restore", End::Answered), "Restored.");
    backend.new_session().unwrap();
    assert!(backend.local_context("interrupted", false).is_err());
}

fn symbolic_turns(backend: &Backend, server: &TcpListener, rx: &Receiver<RequestEvent>) {
    use consilium_backend::MathStatus::*;
    let message = |role: &str, content: &str| Message {
        role: role.into(),
        content: content.into(),
    };
    let ask = |history| {
        backend
            .send_chat(
                "math".into(),
                history,
                vec![],
                true,
                Some("math".into()),
                CancellationToken::new(),
            )
            .unwrap();
        next_chat(server)
    };
    let send = |peer, text| {
        finish(
            peer,
            &[json!({"delta":{"content":text},"finish_reason":"stop"})],
        )
    };
    let question = "Solve y''=y'+y, y(0)=0, y'(0)=1";
    let draft = "y(t)=2^t";
    let good = "phi=(1+sqrt(5))/2, psi=(1-sqrt(5))/2\ny(t)=(e^(phi*t)-e^(psi*t))/sqrt(5)";
    for (first, retry, expected) in [
        (draft, Some(good), Verified),
        (draft, Some("y(t)=e^t"), Mismatch),
        (draft, Some("f(x)=x^2, f'(x)=2x"), Mismatch),
        ("y(t)=unknown(t)", None, Unchecked),
        (good, None, Verified),
    ] {
        backend.new_session().unwrap();
        let mut history = vec![message("user", question)];
        let (peer, request) = ask(history.clone());
        assert!(request["tools"].is_array());
        send(peer, first);
        if let Some(revision) = retry {
            let (peer, correction) = next_chat(server);
            assert!(correction.get("tools").is_none());
            assert!(correction["max_tokens"].as_u64().unwrap() <= 8192);
            assert!(
                correction["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .contains("symbolic check")
            );
            send(peer, revision);
        }
        let mut streamed = String::new();
        let report = loop {
            match rx.recv_timeout(WAIT).unwrap() {
                RequestEvent::Chat {
                    event: StreamEvent::Token(s),
                    ..
                } => streamed.push_str(&s),
                RequestEvent::Chat {
                    event: StreamEvent::Error(e),
                    ..
                } => panic!("{e}"),
                RequestEvent::Chat { .. } => (),
                RequestEvent::Status(done) => break done.local,
            }
        };
        assert_eq!(streamed, first);
        assert_eq!(report.separate_progress(&mut streamed), None);
        let check = report.math.unwrap();
        assert_eq!(check.status, expected, "{}", check.detail);
        if expected == Verified && retry.is_some() {
            assert_eq!(check.original.as_deref(), Some(first));
            assert_eq!(streamed, good);
            history.push(message("assistant", &streamed));
            history.push(message("user", "Continue."));
            let (peer, next) = ask(history);
            let rows = next["messages"].as_array().unwrap();
            assert_eq!(rows[rows.len() - 2]["content"], good);
            let wire = next["messages"].to_string();
            assert!(!wire.contains(first) && !wire.contains("symbolic check"));
            send(peer, "Done.");
            assert_eq!(receive(rx, "math", End::Answered), "Done.");
        } else {
            assert!(check.original.is_none());
            assert_eq!(streamed, first);
        }
    }
    // Stop while the private revision is in flight. No partial revision
    // or previous check can be committed as the answer to this request.
    backend.new_session().unwrap();
    let (peer, _) = ask(vec![message("user", question)]);
    send(peer, draft);
    let (pending, _) = next_chat(server);
    backend.cancel().unwrap();
    drop(pending);
    assert_eq!(receive(rx, "math", End::Stopped), draft);
}
