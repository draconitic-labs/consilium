# Consilium

<p align="center">
  <img src="desktop/icons/cluster/png/consilium-256.png" width="128" alt="Consilium's icon: a cluster of red neurons on black">
</p>

A desktop app for the language models on your computer. Consilium lists what Ollama, LM Studio, llama.cpp, vLLM, Jan and KoboldCpp are serving, and starts `llama-server` itself for a GGUF file you pick. Claude Code, Codex, Gemini and Grok work beside them through their own command-line tools.

It is one native program of about 17 MB for Linux, Windows and macOS. There is no browser engine inside, no account and no telemetry.

<p align="center">
  <img src="docs/consilium-0.3.0.webp" width="960" alt="Consilium's first screen, offering models from Ollama, LM Studio and a GGUF file">
</p>

[Page](https://draconitic.com/consilium/) · [Downloads](https://github.com/draconitic-labs/consilium/releases/latest) · [Changes](CHANGELOG.md)

## Install

**Linux and macOS**, for the current user. Run it again to update.

```bash
curl -fsSL https://raw.githubusercontent.com/draconitic-labs/consilium/main/packaging/install.sh | sh
```

**Homebrew**, on macOS or Linux.

```bash
brew install draconitic-labs/tap/consilium
```

**Scoop**, on Windows.

```powershell
scoop bucket add draconitic https://github.com/draconitic-labs/scoop-bucket
scoop install consilium
```

Or take a file from the [latest release](https://github.com/draconitic-labs/consilium/releases/latest).

| System | File |
| --- | --- |
| Debian, Ubuntu | `consilium_<version>_amd64.deb` or `arm64` |
| Fedora, openSUSE | `consilium-<version>-1.x86_64.rpm` or `aarch64` |
| Arch | `consilium-<version>-1-x86_64.pkg.tar.zst` |
| Any Linux | `consilium-<version>-x86_64.AppImage`, also on [AppImageHub](https://appimage.github.io/Consilium/), or the `.tar.gz` |
| Windows 10 and 11 | `Consilium_<version>_x64-setup.exe`, or the portable zip |
| macOS 11 and later | `consilium-<version>-macos-arm64.tar.gz` or `x86_64` |

Linux builds need glibc 2.35 (Ubuntu 22.04, Fedora 36, Debian 12) or newer. The Windows files aren't signed, so SmartScreen asks before the first start. The macOS app isn't notarized. The install script and Homebrew avoid that question; after a download in a browser, right-click the app and choose Open. `SHA256SUMS` in each release covers every file.

## Use a model on this computer

Start Consilium. The first screen shows what it found.

- **A program is already serving models.** Consilium asks the usual local ports and names the program behind each one: Ollama (11434), LM Studio (1234), llama-server (8080), vLLM (8000), Jan (1337), KoboldCpp (5001), text-generation-webui (5000) and GPT4All (4891). Press Enter to use the first.
- **You have GGUF files.** Consilium looks in `~/models` and in the folders of LM Studio, Ollama, Jan, llama.cpp and Hugging Face. With `llama-server` on your `PATH`, your first message starts it on a free port. It stops when you close the window. [Basalt](https://github.com/jesdga95/basalt) packs work the same way when `basalt` is installed.
- **Nothing yet.** Install [Ollama](https://ollama.com), run `ollama pull qwen3:8b` and Consilium lists it within ten seconds.

While a local model answers, its speed is shown beside it. **Details** on a finished answer gives the tokens read and written, tokens per second, and how long the first word took. **Context** shows how full the window is.

On Linux with systemd, a server that Consilium starts may use up to 80% of the memory, so a model that is too large ends the server and not your session. Its log is in `~/.cache/consilium`.

### Settings for local models

All are optional environment variables. They can also go in the [settings file](#settings-file).

| Variable | Default | Purpose |
| --- | --- | --- |
| `CONSILIUM_MODEL_DIRS` | the folders above | Folders to search for model files, separated like `PATH` |
| `CONSILIUM_LOCAL_ENDPOINTS` | none | Base URLs of servers on other local ports, separated by commas |
| `CONSILIUM_LOCAL_MODEL` | first found | `file:/path/model.gguf` or `http://host:port#model` |
| `CONSILIUM_LOCAL_CONTEXT` | per model | Context length for a server Consilium starts |
| `CONSILIUM_LLAMA_SERVER` | `llama-server` on `PATH` | The llama.cpp server to start |
| `CONSILIUM_LLAMA_ARGS` | none | More options for it, such as `-ngl 20` |
| `CONSILIUM_BASALT` | `basalt` on `PATH` | The Basalt program to start |
| `CONSILIUM_LOCAL_ENGINE` | none | Any other server, as a command with `{model}`, `{port}` and `{context}` |
| `CONSILIUM_LOCAL_FORMATS` | `gguf` | File types that command loads |
| `CONSILIUM_LOCAL_MEMORY_MAX` | 80% of memory | Memory limit for a started server (Linux) |
| `CONSILIUM_LOCAL_NO_SCOPE` | unset | Start it without that limit |
| `CONSILIUM_LOCAL_KEEP_SERVER` | unset | Leave the model loaded after Consilium closes |

A custom server needs `GET /v1/models` and a streaming `POST /v1/chat/completions`.

## Let a local model use files

A new chat starts with tools off. Open **Access** under the composer to change that for this chat.

| Access | What the model can do |
| --- | --- |
| Chat | Nothing outside the conversation |
| Inspect | Read the folders you select |
| Workspace | Edit files and run commands in one folder. You approve each change and command |
| Workspace Auto | The same without asking |
| PC Review | Everything your user can do, each step after you approve it. Only for servers Consilium started |
| Full PC | The same without asking |

In the workspace modes on Linux, commands run inside [Bubblewrap](https://github.com/containers/bubblewrap): no network, and nothing of your home folder but the workspace, your toolchains and folders you add. Where Bubblewrap isn't available (Windows, macOS, some containers), the model can list, read and edit files, and commands and searches are refused. The PC modes run commands without a sandbox. On Windows they need [Git for Windows](https://git-scm.com/downloads/win), which brings `bash`. Existing `.git` folders, `.env` files, private keys and sign-ins stay out of reach of the file tools.

`CONSILIUM_LOCAL_NETWORK=1` lets sandboxed commands use the network.

## Use other services

Consilium starts the official command-line tool of each service and leaves its sign-in alone.

| Service | Install and sign in with | Another path or model |
| --- | --- | --- |
| Claude Code | `claude auth login` | `CLAUDE_CLI_BIN`, `CLAUDE_MODEL` |
| Codex | `codex login --device-auth` | `CODEX_CLI_BIN`, `CODEX_MODEL` |
| Gemini, through Antigravity | `agy` | `ANTIGRAVITY_CLI_BIN`, `GEMINI_MODEL` |
| Grok | `grok login` | `GROK_CLI_BIN`, `GROK_MODEL` |

**Antigravity shows your prompt to other programs on the computer**, because it takes it as a command-line argument. That route stays off until you set `CONSILIUM_ALLOW_VISIBLE_PROMPTS=1`.

Direct APIs work with your own keys and may cost money per request.

| Service | Needs | Another address |
| --- | --- | --- |
| Any OpenAI-compatible server | `OPENAI_COMPAT_BASE_URL`, `OPENAI_COMPAT_MODEL` | optional `OPENAI_COMPAT_API_KEY`, `OPENAI_COMPAT_NAME` |
| OpenAI | `OPENAI_API_KEY`, `OPENAI_MODEL` | `OPENAI_API_URL` |
| Anthropic | `ANTHROPIC_API_KEY`, `ANTHROPIC_MODEL` | `ANTHROPIC_API_URL` |
| Gemini | `GEMINI_API_KEY`, `GEMINI_API_MODEL` | `GEMINI_API_BASE_URL` |
| xAI | `XAI_API_KEY` | `GROK_API_URL` |
| Mistral | `MISTRAL_API_KEY`, `MISTRAL_MODEL` | `MISTRAL_API_URL` |
| DeepSeek | `DEEPSEEK_API_KEY`, `DEEPSEEK_MODEL` | `DEEPSEEK_API_URL` |

Consilium opens on the local agent. `CONSILIUM_DEFAULT_PROVIDER=claude`, or another service's name, changes that.

## Watch running agents

On Linux, **Agents** (Alt+2) shows the Claude Code and Codex sessions running on the computer with their messages, tool calls and subagents. You can write to them from there. It reads the session files in `~/.claude` and `~/.codex`.

## Keys

| Key | Does |
| --- | --- |
| Enter | Send, or use the first model on the first screen |
| Shift+Enter | New line, or use the second model on the first screen |
| Escape | Stop an answer, close a menu |
| Ctrl+N | New chat |
| Alt+1, Alt+2 | Chat, Agents |

`consilium --still` keeps the background from moving. The desktop's reduced-motion setting does too.

## Settings file

Consilium reads one optional file and never writes to it. Environment variables win over it. [.env.example](.env.example) lists every setting.

| System | Location |
| --- | --- |
| Linux, macOS | `~/.config/consilium/.env` |
| Windows | `%APPDATA%\Flintglade\Consilium\.env` |

Keep it private if it holds keys: `chmod 600 ~/.config/consilium/.env`. `CONSILIUM_ENV_FILE` points to another file. Consilium never reads `.env` files from the folder it was started in.

## Where chats are kept

| System | File |
| --- | --- |
| Linux, macOS | `~/.local/share/grok-chat/sessions.json` |
| Windows | `%LOCALAPPDATA%\Flintglade\Consilium\sessions.json` |

The file holds everything you typed, unencrypted. Attached files aren't kept, only their names. Each save keeps the one before it as `sessions.json.bak`. `GROK_CHAT_DATA_DIR` moves the folder.

## Build it

Rust is the only thing needed. The toolchain and every dependency are pinned.

```bash
cargo run --locked --release -p consilium-app
```

`consilium --shots <folder>` draws every view with sample content into pictures, without a display. The workspace also has a terminal app for Grok and the xAI API: `cargo run --locked --release -p grok-chat -- --help`.

| Folder | What it is |
| --- | --- |
| [`core`](core) | Services, local servers, tools and the sandbox |
| [`desktop/backend`](desktop/backend) | Chats, models and sessions, without a window |
| [`desktop/app`](desktop/app) | The window, on [wisp](https://github.com/draconitic-labs/wisp) |
| [`desktop/field`](desktop/field) | The moving background, drawn by the CPU |
| [`tui`](tui) | The terminal app |

[CONTRIBUTING.md](CONTRIBUTING.md) has the checks a change must pass.

## Support

Every feature is free and stays free. [Patreon](https://www.patreon.com/c/zach457) pays for the work on it.

[Draconitic Labs](https://draconitic.com/) publishes Consilium under the [Apache License 2.0](LICENSE). [Third-party notices](THIRD_PARTY_NOTICES.txt) cover its dependencies and the Inter and Michroma typefaces. Models have licences of their own.
