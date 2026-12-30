//! Drive separate desktop clients and one deliberately slow, private worker.
#![cfg(target_os = "linux")]

use consilium_backend::{Backend, BackendEvent, Message, StreamEvent};
use std::{env, fs, path::Path, process::Command, sync::mpsc, time::Duration};

#[test]
fn managed_clients() {
    if let Ok(id) = env::var("CONSILIUM_TEST_CLIENT") {
        return private_client(id);
    }
    let status = Command::new("/usr/bin/python3")
        .env_clear()
        .arg("-I")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/managed.py"))
        .arg(env::current_exe().unwrap())
        .arg(env!("CARGO_TARGET_TMPDIR"))
        .status()
        .unwrap();
    assert!(status.success());
}

fn private_client(id: String) {
    let home = env::current_dir().unwrap();
    assert_eq!(home.parent(), Some(Path::new(env!("CARGO_TARGET_TMPDIR"))));
    assert_eq!(Path::new(&env::var_os("HOME").unwrap()), home);
    if id == "scope-start" {
        // This test provides both fake commands in its isolated home.
        assert_eq!(env::var_os("PATH").as_deref(), Some(home.as_os_str()));
        assert!(home.join("systemd-run").is_file() && home.join("systemctl").is_file());
    } else {
        assert!(env::var_os("CONSILIUM_LOCAL_NO_SCOPE").is_some());
    }
    let (tx, rx) = mpsc::channel();
    let backend = Backend::new(move |e| tx.send(e).unwrap());
    if id != "unused" {
        backend.set_provider("local").unwrap();
        backend.set_model(&env::var("FILE_ID").unwrap()).unwrap();
        let prompt = Message {
            role: "user".into(),
            content: id.clone(),
        };
        backend
            .send_message(id.clone(), vec![prompt], vec![], false)
            .unwrap();
        let mut answer = String::new();
        let mut error = None;
        let mut stopped = false;
        loop {
            if !stopped && Path::new(&format!("stop-{id}")).exists() {
                if id.starts_with("close") {
                    backend.shutdown();
                    return;
                }
                backend.cancel().unwrap();
                stopped = true;
            }
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(BackendEvent::Chat { event, .. }) => match event {
                    StreamEvent::Token(text) => answer.push_str(&text),
                    StreamEvent::Error(e) => error = Some(e),
                    StreamEvent::Thought(text) if text.starts_with("Waiting") => {
                        fs::write(format!("waiting-{id}"), "").unwrap();
                    }
                    _ => (),
                },
                Ok(BackendEvent::Status(_)) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => panic!("{e}"),
            }
        }
        if let Ok(expected) = env::var("EXPECTED_ERROR") {
            assert!(error.unwrap().contains(&expected));
        } else {
            assert_eq!(error, None);
            assert_eq!(answer, if stopped { "" } else { "OK" });
        }
        fs::write(format!("done-{id}"), "").unwrap();
        while Path::new(&format!("defer-{id}")).exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    backend.shutdown();
}
