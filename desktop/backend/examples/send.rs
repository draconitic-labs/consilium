//! Sends one message through the backend and prints what comes back. For
//! local models it first lists what this computer has. It ends with an error
//! code when no answer came, so it can check a setup:
//! `cargo run -p consilium-backend --example send -- <provider> [model] [prompt]`.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use consilium_backend::{Backend, BackendEvent, Message, StreamEvent};

fn main() {
    let mut args = std::env::args().skip(1);
    let provider = args.next().unwrap_or_else(|| "local".into());
    let model = args.next();
    let prompt = args
        .next()
        .unwrap_or_else(|| "In one short sentence: what is a neural network?".into());

    let (tx, rx) = mpsc::channel();
    let backend = Backend::new(move |event| {
        let _ = tx.send(event);
    });
    let status = backend.set_provider(&provider).expect("set provider");
    println!("provider {} · model {}", status.provider, status.model);
    if provider == "local" {
        for m in backend.list_local_models() {
            let about = m.description.unwrap_or_default();
            println!("found {} · {} · {about}", m.id, m.name);
        }
    }
    if let Some(model) = model {
        let status = backend.set_model(&model).expect("set model");
        println!("model {}", status.model);
    }
    let started = Instant::now();
    backend
        .send_message(
            "example-1".into(),
            vec![Message {
                role: "user".into(),
                content: prompt,
            }],
            Vec::new(),
            false,
        )
        .expect("send");
    let (mut tokens, mut thoughts, mut first) = (0usize, 0usize, None);
    let mut answer = String::new();
    let mut failed = false;
    loop {
        match rx
            .recv_timeout(Duration::from_secs(600))
            .expect("no event for 10 minutes")
        {
            BackendEvent::Chat { request_id, event } => {
                assert_eq!(request_id, "example-1");
                match event {
                    StreamEvent::Token(text) => {
                        first.get_or_insert_with(|| started.elapsed());
                        tokens += 1;
                        answer.push_str(&text);
                    }
                    StreamEvent::Thought(text) => {
                        thoughts += 1;
                        if text.starts_with("Route:") {
                            println!("thought: {}", text.trim());
                        }
                    }
                    StreamEvent::Finished => println!("finished"),
                    StreamEvent::Error(error) => {
                        failed = true;
                        println!("error: {error}");
                    }
                }
            }
            BackendEvent::Status(status) => {
                println!(
                    "status after the request: provider {} · model {}",
                    status.provider, status.model
                );
                break;
            }
        }
    }
    println!(
        "{tokens} token events, {thoughts} thought events, first token {:?}, total {:?}",
        first.unwrap_or_default(),
        started.elapsed()
    );
    println!("answer: {}", answer.trim());
    // A second request is accepted once the first has finished.
    assert!(backend.cancel().is_ok());
    backend.shutdown();
    std::process::exit(i32::from(failed || answer.trim().is_empty()));
}
