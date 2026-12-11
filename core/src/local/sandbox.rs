//! How far the local agent's tools reach.
//!
//! A local model does what the engine's replies say, and the files and
//! command output it reads can carry instructions of their own. So its tools
//! get the kind of box the cloud agent routes run in (Codex's
//! `workspace-write` sandbox, Claude Code's permission mode):
//!
//! - Shell commands run under bubblewrap: the file system read-only except
//!   the workspace, no network, no session bus or other sockets under `/run`,
//!   a fresh `/tmp`, and an environment without credentials.
//! - Inside the workspace, the hidden entries at the top of the home folder
//!   (shell start-up files, `~/.config`, `~/.local/bin`, `~/.cargo`) and
//!   `~/bin` stay read-only, so a command cannot plant something that runs
//!   later outside the box.
//! - Credential stores (SSH and GnuPG keys, cloud CLI logins, Consilium's own
//!   settings with the cloud API keys) are hidden from both the shell and the
//!   file tools.
//! - The file tools follow the same rules, after resolving symbolic links,
//!   and also never write `.git` internals or `.env` files.
//!
//! Without bubblewrap (macOS, Windows, or a Linux without it) shell commands
//! are not run at all unless the user sets `CONSILIUM_LOCAL_UNSANDBOXED=1`.
//! `CONSILIUM_LOCAL_WORKSPACE` moves the writable folder (default: home) and
//! `CONSILIUM_LOCAL_NETWORK=1` lets sandboxed commands use the network.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use super::tools::{home, which};

/// Credential stores, relative to the home folder.
const SECRETS: [&str; 18] = [
    ".ssh",
    ".gnupg",
    ".pki",
    ".netrc",
    ".git-credentials",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".password-store",
    ".local/share/keyrings",
    ".config/gh",
    ".config/gcloud",
    ".claude",
    ".claude.json",
    ".codex",
    ".gemini",
    ".grok",
];

/// Environment variables a sandboxed command keeps. Everything else, the
/// cloud API keys Consilium loaded among them, is left out.
const KEPT_ENV: [&str; 16] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "TZ",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOROOT",
    "JAVA_HOME",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "PYENV_ROOT",
    "NVM_DIR",
];

#[derive(Debug, Clone)]
pub struct Policy {
    /// The folder the agent may change, resolved.
    pub workspace: PathBuf,
    home: PathBuf,
    secrets: Vec<PathBuf>,
    network: bool,
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize(path))
}

/// `.` and `..` taken out without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The real location of `path`: the deepest part that exists, with its
/// symbolic links resolved, and the rest (which cannot be a link yet)
/// appended.
fn real_location(path: &Path) -> PathBuf {
    let path = normalize(path);
    let mut existing = path.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(existing) {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path,
        }
    }
}

impl Policy {
    /// A policy whose workspace is `dir`, with nothing else guarded.
    #[cfg(test)]
    pub fn confined_to(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).expect("test workspace");
        let workspace = resolved(dir);
        Self {
            home: workspace.join("no-home"),
            workspace,
            secrets: Vec::new(),
            network: false,
        }
    }

    pub fn from_env() -> Self {
        let home = resolved(&home());
        let workspace = std::env::var_os("CONSILIUM_LOCAL_WORKSPACE")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute() && dir.is_dir())
            .map(|dir| resolved(&dir))
            .unwrap_or_else(|| home.clone());
        let mut secrets: Vec<PathBuf> = SECRETS.iter().map(|s| home.join(s)).collect();
        if let Some(dir) =
            crate::user_config_env_path().and_then(|p| p.parent().map(Path::to_path_buf))
        {
            secrets.push(dir);
        }
        let secrets = secrets.iter().map(|p| resolved(p)).collect();
        Self {
            workspace,
            home,
            secrets,
            network: flag("CONSILIUM_LOCAL_NETWORK"),
        }
    }

    fn secret(&self, real: &Path) -> bool {
        self.secrets.iter().any(|secret| real.starts_with(secret))
    }

    /// Top-level entries of the home folder that stay read-only: hidden ones
    /// and `bin`, where start-up files, settings and programs on PATH live.
    fn guarded_home_entry(&self, real: &Path) -> bool {
        real.strip_prefix(&self.home)
            .ok()
            .and_then(|rest| rest.components().next())
            .is_some_and(|first| {
                let name = first.as_os_str().to_string_lossy();
                name.starts_with('.') || name == "bin"
            })
    }

    /// Where a read of `path` really goes, or why it may not.
    pub fn readable(&self, path: &Path) -> Result<PathBuf, String> {
        let real = real_location(path);
        if self.secret(&real) {
            return Err(format!(
                "Not read: {} holds keys or sign-in data, which the local agent may not open.",
                path.display()
            ));
        }
        Ok(real)
    }

    /// Where a write to `path` really goes, or why it may not.
    pub fn writable(&self, path: &Path) -> Result<PathBuf, String> {
        let real = real_location(path);
        let refuse = |why: &str| Err(format!("Not written: {} {why}.", path.display()));
        if self.secret(&real) {
            return refuse("holds keys or sign-in data");
        }
        if !real.starts_with(&self.workspace) {
            return refuse(&format!(
                "is outside the folder the local agent may change ({})",
                self.workspace.display()
            ));
        }
        if self.guarded_home_entry(&real) {
            return refuse("is a hidden file or folder at the top of the home folder, or in ~/bin, where settings, start-up files and programs live");
        }
        if real.components().any(|c| c.as_os_str() == ".git") {
            return refuse("is inside a .git folder; use git commands for that");
        }
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned());
        if name.is_some_and(|n| n == ".env" || n.starts_with(".env.")) {
            return refuse("is an .env file, which holds secrets");
        }
        Ok(real)
    }

    /// One sentence for the system prompt.
    pub fn describe(&self) -> String {
        let shell = match sandbox() {
            Some(_) => format!(
                "Shell commands run in a sandbox: only {} can be changed (not hidden files or folders at the top of the home folder), /tmp is emptied after each command, and {}.",
                self.workspace.display(),
                if self.network { "the network is available" } else { "there is no network" }
            ),
            None if flag("CONSILIUM_LOCAL_UNSANDBOXED") => format!(
                "Shell commands run without a sandbox. Change files only inside {}.",
                self.workspace.display()
            ),
            None => "Shell commands are turned off on this computer (no sandbox is available); use the file tools.".to_string(),
        };
        format!("{shell} Keys and sign-in data (such as ~/.ssh) cannot be read.")
    }

    /// A command that runs `program args` in `cwd` inside the sandbox, or
    /// why none can run. Without a sandbox, a command that only reads
    /// (`require_sandbox` false) runs directly, with the same environment.
    pub fn command(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        require_sandbox: bool,
    ) -> Result<tokio::process::Command, String> {
        let mut command = match sandbox() {
            Some(bwrap) => {
                let mut c = tokio::process::Command::new(bwrap);
                c.args(self.bwrap_args(cwd)).arg("--").arg(program);
                c
            }
            None if !require_sandbox || flag("CONSILIUM_LOCAL_UNSANDBOXED") => {
                let mut c = tokio::process::Command::new(program);
                c.current_dir(cwd);
                c
            }
            None => {
                return Err("Not run: shell commands need a sandbox, and bubblewrap (bwrap) is not available on this computer. Use read_file, list_dir, search, write_file and edit_file instead. The user can install bubblewrap, or allow unsandboxed commands with CONSILIUM_LOCAL_UNSANDBOXED=1.".to_string());
            }
        };
        command.args(args).env_clear();
        for (key, value) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if KEPT_ENV.contains(&name.as_ref()) || name.starts_with("LC_") {
                command.env(&key, value);
            }
        }
        command
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .env("TMPDIR", "/tmp");
        Ok(command)
    }

    fn bwrap_args(&self, cwd: &Path) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        let mut add = |items: &[&str]| args.extend(items.iter().map(|s| s.to_string()));
        add(&["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
        add(&["--tmpfs", "/tmp", "--tmpfs", "/var/tmp", "--tmpfs", "/run"]);
        if self.network {
            // Name resolution on systemd and NetworkManager systems.
            add(&[
                "--ro-bind-try",
                "/run/systemd/resolve",
                "/run/systemd/resolve",
            ]);
            add(&[
                "--ro-bind-try",
                "/run/NetworkManager",
                "/run/NetworkManager",
            ]);
        }
        let workspace = self.workspace.display().to_string();
        add(&["--bind", &workspace, &workspace]);
        if let Ok(entries) = std::fs::read_dir(&self.home) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
                if !is_link && path.starts_with(&self.workspace) && self.guarded_home_entry(&path) {
                    let path = path.display().to_string();
                    add(&["--ro-bind", &path, &path]);
                }
            }
        }
        for secret in &self.secrets {
            let Ok(meta) = std::fs::symlink_metadata(secret) else {
                continue;
            };
            let path = secret.display().to_string();
            if meta.is_dir() {
                add(&["--tmpfs", &path]);
            } else {
                add(&["--ro-bind", "/dev/null", &path]);
            }
        }
        add(&["--unshare-all"]);
        if self.network {
            add(&["--share-net"]);
        }
        add(&["--die-with-parent", "--new-session"]);
        add(&["--chdir", &cwd.display().to_string()]);
        args
    }
}

/// Whether shell commands can run in a sandbox here.
pub fn available() -> bool {
    sandbox().is_some()
}

/// bubblewrap, when it is installed and can make a sandbox here (it cannot
/// inside some containers, or where unprivileged namespaces are off).
fn sandbox() -> Option<&'static Path> {
    static BWRAP: OnceLock<Option<PathBuf>> = OnceLock::new();
    BWRAP
        .get_or_init(|| {
            if !cfg!(target_os = "linux") {
                return None;
            }
            let bwrap = which("bwrap")?;
            std::process::Command::new(&bwrap)
                .args(["--ro-bind", "/", "/", "--unshare-all", "--", "true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
                .then_some(bwrap)
        })
        .as_deref()
}

/// Environment variable names that look like credentials, for processes
/// that need most of the environment (an inference engine needs its GPU
/// settings) but none of the cloud keys.
pub fn looks_secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
        "COOKIE",
    ]
    .iter()
    .any(|word| name.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(root: &Path) -> Policy {
        let home = resolved(root);
        Policy {
            workspace: home.join("work"),
            secrets: vec![home.join(".ssh"), home.join(".config/consilium")],
            home,
            network: false,
        }
    }

    #[test]
    fn writes_stay_in_the_workspace_and_out_of_guarded_places() {
        let root = std::env::temp_dir().join(format!("consilium-policy-{}", std::process::id()));
        std::fs::create_dir_all(root.join("work/project/.git")).unwrap();
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        let p = policy(&root);
        assert!(p.writable(&root.join("work/project/main.rs")).is_ok());
        assert!(p.writable(&root.join("work/new/dir/file.txt")).is_ok());
        for refused in [
            root.join("elsewhere.txt"),
            root.join("work/../elsewhere.txt"),
            root.join("work/project/.git/config"),
            root.join("work/project/.env"),
            root.join("work/project/.env.local"),
            root.join(".ssh/authorized_keys"),
            PathBuf::from("/etc/passwd"),
        ] {
            assert!(p.writable(&refused).is_err(), "{}", refused.display());
        }
        #[cfg(unix)]
        {
            // A link inside the workspace does not lead a write out of it.
            let link = root.join("work/out");
            let _ = std::os::unix::fs::symlink(&root, &link);
            assert!(p.writable(&link.join("escaped.txt")).is_err());
            let key_link = root.join("work/key");
            let _ = std::os::unix::fs::symlink(root.join(".ssh"), &key_link);
            assert!(p.readable(&key_link.join("id_ed25519")).is_err());
        }
        assert!(p.readable(&root.join(".ssh/id_ed25519")).is_err());
        assert!(p.readable(&root.join(".config/consilium/.env")).is_err());
        assert!(p.readable(&root.join("work/project/main.rs")).is_ok());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn home_as_workspace_guards_hidden_entries_and_bin() {
        let root = std::env::temp_dir().join(format!("consilium-home-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut p = policy(&root);
        p.workspace = p.home.clone();
        assert!(p.writable(&root.join("notes/todo.md")).is_ok());
        assert!(p.writable(&root.join(".bashrc")).is_err());
        assert!(p
            .writable(&root.join(".config/autostart/x.desktop"))
            .is_err());
        assert!(p.writable(&root.join(".local/bin/ls")).is_err());
        assert!(p.writable(&root.join("bin/ls")).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn credential_names_are_recognised() {
        for name in [
            "XAI_API_KEY",
            "GITHUB_TOKEN",
            "aws_secret_access_key",
            "SSH_AUTH_SOCK",
        ] {
            assert!(looks_secret(name), "{name}");
        }
        for name in ["PATH", "CUDA_VISIBLE_DEVICES", "LD_LIBRARY_PATH", "HOME"] {
            assert!(!looks_secret(name), "{name}");
        }
    }

    #[test]
    fn sandbox_hides_secrets_and_cuts_the_network() {
        let root = std::env::temp_dir().join(format!("consilium-bwrap-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        let p = policy(&root);
        let args = p.bwrap_args(&root.join("work"));
        let joined = args.join(" ");
        assert!(joined.starts_with("--ro-bind / /"));
        assert!(joined.contains("--tmpfs /run"));
        assert!(joined.contains(&format!("--tmpfs {}", p.home.join(".ssh").display())));
        assert!(joined.contains("--unshare-all"));
        assert!(!joined.contains("--share-net"));
        std::fs::remove_dir_all(&root).ok();
    }

    /// Runs a script in the sandbox and returns what it printed.
    async fn run(p: &Policy, script: &str) -> String {
        let args = ["-c".to_string(), format!("exec 2>&1\n{script}")];
        let output = p
            .command("bash", &args, &p.workspace, true)
            .unwrap()
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[tokio::test]
    async fn a_sandboxed_command_is_held_to_the_workspace() {
        if !available() {
            return;
        }
        // Not under /tmp, which the sandbox replaces with its own.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target")
            .join(format!("sandbox-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::write(root.join(".ssh/id_test"), "PRIVATE KEY").unwrap();
        std::fs::write(root.join(".bashrc"), "# start-up\n").unwrap();
        let p = policy(&root);
        let home = p.home.display().to_string();

        let text = run(
            &p,
            &format!(
                "cat {home}/.ssh/id_test; echo out > {home}/outside.txt; echo in > inside.txt; \
                 echo NET; cat /proc/net/dev; echo ENV; env"
            ),
        )
        .await;
        assert!(!text.contains("PRIVATE KEY"), "{text}");
        assert!(!root.join("outside.txt").exists());
        assert!(root.join("work/inside.txt").exists());
        let (_, net) = text.split_once("NET").unwrap();
        let (net, env) = net.split_once("ENV").unwrap();
        let interfaces: Vec<&str> = net
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(name, _)| name.trim())
            .collect();
        assert_eq!(interfaces, ["lo"], "{net}");
        for line in env.lines() {
            let name = line.split('=').next().unwrap_or_default();
            assert!(!looks_secret(name), "{name} reached the sandbox");
            assert!(name != "DBUS_SESSION_BUS_ADDRESS" && name != "SSH_AUTH_SOCK");
        }

        // With the home folder as the workspace, its start-up files stay
        // read-only and its keys hidden.
        let at_home = Policy {
            workspace: p.home.clone(),
            ..p
        };
        let text = run(
            &at_home,
            "echo planted >> .bashrc; cat .ssh/id_test; echo notes > notes.txt",
        )
        .await;
        assert!(!text.contains("PRIVATE KEY"), "{text}");
        assert_eq!(
            std::fs::read_to_string(root.join(".bashrc")).unwrap(),
            "# start-up\n"
        );
        assert!(root.join("notes.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }
}
