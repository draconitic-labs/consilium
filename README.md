# Consilium

<p align="center">
  <img src="desktop/icons/consilium.svg" width="160" alt="Consilium icon: a particle iris">
</p>

Run a model on your own machine or choose a provider for each conversation. Consilium Desktop connects to local servers, official provider CLIs and direct APIs. It shows which route it selected and why. The terminal app supports Grok CLI and the optional xAI API.

[Project page](https://ai.draconitic.com/consilium) · [Source](https://github.com/draconitic-labs/consilium) · [Downloads](#downloads) · [Local setup](#start-with-a-local-model)

<p align="center">
  <img src="docs/consilium-0.2.0.webp" width="960" alt="Consilium 0.2.0 desktop: a conversation with a local model, the session list and connectors on the left, and the particle field in the margins">
</p>

[Draconitic Labs](https://draconitic.com/) publishes Consilium under the [Apache License 2.0](LICENSE). All features are free. A local setup needs no cloud account, subscription or Consilium service. Optional providers may charge for access or usage.

## Downloads

Get [Consilium 0.2.0](https://github.com/draconitic-labs/consilium/releases/tag/v0.2.0) and compare your download with `SHA256SUMS`. **Windows binaries and installers are unsigned.** Windows may show an unknown-publisher or SmartScreen warning.

| Platform | File | Notes |
| --- | --- | --- |
| Windows x86_64 | `Consilium_0.2.0_x64-setup.exe` | NSIS installer for the current user. Downloads WebView2 if it is missing |
| Windows x86_64 | `Consilium_0.2.0_x64_en-US.msi` | MSI installer for all users. Downloads WebView2 if it is missing |
| Windows x86_64 | `Consilium_0.2.0_windows_x86_64_portable.zip` | `Consilium.exe` without an installer. Needs WebView2 already installed |
| Linux x86_64 | `consilium-0.2.0-x86_64.AppImage` | Also listed on [AppImageHub](https://appimage.github.io/Consilium/) |
| Linux x86_64 | `Consilium_0.2.0_amd64.deb` | Debian package |
| Linux x86_64 | `Consilium-0.2.0-1.x86_64.rpm` | RPM package |
| Linux from source | Local Flatpak recipe | Supports local compatible endpoints and direct APIs. Host provider CLIs are outside its sandbox |

Linux packages build on Ubuntu 22.04. Windows installers display the licence during setup. Each package includes the licence and third-party notices.

Earlier releases used the Flintglade name. The application ID `com.flintglade.consilium` and Windows `Flintglade\Consilium` folders keep existing installations and catalogue entries working.

## Start with a local model

1. Start an OpenAI-compatible chat-completions server and load a model. Copy the exact model ID it reports.
2. Set the base URL and model in your [per-user configuration](#provider-configuration). For Ollama with `qwen3:8b` installed, the file needs these two lines.

   ```dotenv
   OPENAI_COMPAT_BASE_URL=http://127.0.0.1:11434/v1
   OPENAI_COMPAT_MODEL=qwen3:8b
   ```

3. Launch Consilium Desktop. In the provider control, choose the compatible endpoint and check the model name before sending a message. If you are building from source, [install the build dependencies](#build-test-and-run) first, then run `make run-desktop`.

| Server | Example base URL |
| --- | --- |
| Ollama | `http://127.0.0.1:11434/v1` |
| LM Studio | `http://127.0.0.1:1234/v1` |
| llama.cpp | `http://127.0.0.1:8080/v1` |
| vLLM | `http://127.0.0.1:8000/v1` |

This compatible endpoint route connects when selected. The native preview's [Local agent](#local-mode) also discovers running engines. The model catalogue suggests Llama, Qwen, Mistral, DeepSeek, Gemma, gpt-oss, Phi, GLM and Kimi families. Check your server for installed IDs and capabilities. Model weights have their own licences.

## Provider configuration

Process variables take precedence over the optional `.env` file. To use a different file, set `CONSILIUM_ENV_FILE` to its absolute path.

| Platform | Per-user `.env` location |
| --- | --- |
| Linux | `${XDG_CONFIG_HOME:-$HOME/.config}/consilium/.env` |
| Windows | `%APPDATA%\Flintglade\Consilium\.env` (falling back to `%LOCALAPPDATA%`) |

For a first Linux setup from a checkout, copy [the example](.env.example) only if the file doesn't already exist. Keep your configuration private.

```bash
config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/consilium"
mkdir -p "$config_dir"
if [ ! -e "$config_dir/.env" ] && [ ! -L "$config_dir/.env" ]; then
  install -m 600 .env.example "$config_dir/.env"
fi
```

Only use trusted configuration. These settings can change which executable runs and where credentials go. Consilium never searches the launch directory or its parents for `.env` files. It reads your chosen file without creating or changing it. Keep credentials out of Git and use `chmod 600` on an existing Linux file.

### Local and compatible endpoints

| Variable | Required | Description |
| --- | --- | --- |
| `OPENAI_COMPAT_BASE_URL` | Yes | Base ending in `/v1`, or a full `/chat/completions` URL |
| `OPENAI_COMPAT_MODEL` | Yes | Exact model ID exposed by the endpoint |
| `OPENAI_COMPAT_API_KEY` | No | Bearer token when the endpoint requires one |
| `OPENAI_COMPAT_NAME` | No | Friendly label shown for the endpoint |

### Subscription CLI routes

Install the official CLI for the provider you want. Select **Sign in** in the connector list or run the matching command below. **Installed** means Consilium found the executable. Account status can require an interactive check.

| Route | Sign-in command | Binary override | Model override |
| --- | --- | --- | --- |
| Grok Build CLI | `grok login` | `GROK_CLI_BIN` | `GROK_MODEL` |
| Claude Code | `claude auth login` | `CLAUDE_CLI_BIN` | `CLAUDE_MODEL` |
| Codex | `codex login --device-auth` | `CODEX_CLI_BIN` | `CODEX_MODEL` |
| Gemini through Antigravity | `agy` | `ANTIGRAVITY_CLI_BIN` | `GEMINI_MODEL` |

Use full paths for binary overrides. Shell expressions stay literal. On Windows, Consilium looks for `.exe`, `.cmd` and `.bat` launchers on `PATH` and in common per-user installation folders.

The desktop reads `codex debug models` once per session for model names and reasoning levels. **Codex CLI default** stays first and is the only choice if the catalogue can't be read.

Each CLI runs as a child process and handles its own sign-in. Consilium neither reads nor stores CLI OAuth tokens. Each adapter builds its own commands so instruction files and permission modes stay separate. Vendors control their own diagnostics and telemetry.

The Linux compatibility check used Grok CLI 0.2.99, Claude Code 2.1.197, Codex CLI 0.144.1 and Antigravity CLI 1.1.1. These tools update separately. A missing or incompatible executable leaves its route unavailable. Planned connectors can appear in the catalogue before they are usable.

#### Antigravity prompt visibility

**Other local processes may see the prompt.** Antigravity 1.1.1 takes non-interactive input through the `--print` argument. Its Agent route stays disabled until you accept that exposure with `CONSILIUM_ALLOW_VISIBLE_PROMPTS=1` in trusted configuration. Avoid this route for confidential text on a shared host.

Consilium checks prompt size before launch. The limits are 96 KiB on Linux, 24 KiB for a Windows executable and 6 KiB for a Windows `.cmd` or `.bat` launcher. The last limit accounts for the command interpreter. The Gemini Developer API avoids command-line exposure and these launcher limits.

### Direct API routes

Direct APIs can incur usage charges. A route becomes available when all its required values are set and non-empty.

| Route | Required variables | Optional endpoint override |
| --- | --- | --- |
| xAI | `XAI_API_KEY` | `GROK_API_URL` |
| OpenAI | `OPENAI_API_KEY`, `OPENAI_MODEL` | `OPENAI_API_URL` |
| Anthropic | `ANTHROPIC_API_KEY`, `ANTHROPIC_MODEL` | `ANTHROPIC_API_URL` |
| Gemini | `GEMINI_API_KEY`, `GEMINI_API_MODEL` | `GEMINI_API_BASE_URL` |
| Mistral | `MISTRAL_API_KEY`, `MISTRAL_MODEL` | `MISTRAL_API_URL` |
| DeepSeek | `DEEPSEEK_API_KEY`, `DEEPSEEK_MODEL` | `DEEPSEEK_API_URL` |

`CONSILIUM_API_TIMEOUT_SECS` sets the connection and read timeout (120 seconds by default). `GROK_TIMEOUT_SECS` still works as a fallback.

The selected client reads keys from the environment or your `.env` file. Consilium keeps them out of logs and session history and limits error bodies before display. After rotating a key with the provider, update the configuration and restart the app to replace the cached client.

The terminal uses `GROK_BACKEND=cli` by default. Set `GROK_BACKEND=api` to opt into the metered xAI route. Terminal CLI sessions never switch to it automatically.

## Explainable routing and fallback

For manual Chat startup, `CONSILIUM_DEFAULT_PROVIDER=<provider-id>` selects an active, available Chat route. If the override is unusable, Consilium tries a configured local endpoint, then a direct Chat API, then an installed Chat CLI. Agent-only routes such as Codex and Gemini stay out of Chat.

You can choose a provider yourself or set `CONSILIUM_ROUTING_PROFILE`. The eight profiles are **Balanced**, **Local first**, **Maximum privacy**, **Lowest cost**, **Lowest latency**, **Deep reasoning**, **Agent and tools** and **Long context**. Automatic startup uses the profile's eligible Chat choice and falls back to the manual order above if necessary.

The routing panel lists eligible providers in order and explains the selection. Scores use privacy, cost, latency, reasoning, tool support, context-window ranges and a profile-specific preference for local models. **Agent and tools** enables Agent mode and requires a connector with a tool runtime. Turning Agent mode off returns that profile to Balanced.

| If a request fails | What happens |
| --- | --- |
| Chat, before any answer text | Consilium can try the next eligible provider in the displayed order. |
| Chat, after text appears | The partial answer stays in history, marked interrupted. The app shows the error and how to retry. |
| Agent, at any point after launch | The run stays with its provider. You decide whether to retry. |

## Desktop and terminal controls

These controls describe the packaged desktop and terminal. The [native preview](#native-desktop-app-preview) has its own controls.

Both interfaces accept `/help`, `/clear`, `/new` and `/model <exact-id>`. Clearing hides the visible transcript while preserving context. Starting a new chat or switching models starts with empty context.

| Action | Desktop | Terminal |
| --- | --- | --- |
| Send | Enter | Enter |
| Insert a newline | Shift+Enter, Alt+Enter or Ctrl+J where supported | Alt+Enter or Ctrl+J |
| Cancel | Stop | Ctrl+C during a response |
| Find earlier text | Filter **Recent** by title | Page Up, Page Down or the mouse wheel |
| Exit | Close the window | Ctrl+C while idle |

Run `grok-chat --help` for startup options or `grok-chat --version` to check the version without configuring a provider.

### Desktop details

- The composer menu lists conversation commands. Provider, model, reasoning, routing and Agent controls stay fixed while a request is running. Chat leaves provider tools off.
- You can paste, drop or select images. Support depends on the adapter. Text files go into the request that attached them. See [what gets saved](#local-sessions-and-recovery).
- Colours identify the answering provider. Under **Setup & About**, turn off **Animated particle field** for a still background without WebGL. Software GL defaults to a still image. The animation respects reduced motion, idles at 15 fps and pauses in the background.
- `CONSILIUM_PARTICLES=0` disables the field at startup. One startup freeze triggers a still image on the next launch. Two consecutive freezes disable the setting.
- On Linux with NVIDIA, Consilium sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` unless you already set it or `WEBKIT_DMABUF_RENDERER_FORCE_SHM`.

## Local sessions and recovery

Desktop transcripts and runtime choices live in `sessions.json`. Set `GROK_CHAT_DATA_DIR` to a **directory** to relocate it. Otherwise the app uses these defaults.

| Platform | Default file |
| --- | --- |
| Linux | `${XDG_DATA_HOME:-$HOME/.local/share}/grok-chat/sessions.json` |
| Windows | `%LOCALAPPDATA%\Flintglade\Consilium\sessions.json` |

Windows falls back to `%APPDATA%`, then `%USERPROFILE%\AppData\Local` for the parent folder. If no user location is available, the store falls back to a `grok-chat` directory under the system temporary directory.

**Protect this folder as a private conversation archive.** Typed messages persist. New attachments retain only kind, name, media type and size. Reloading a chat restores the attachment chip. Reattach the file if another request needs the original contents.

A save writes and syncs a temporary file in the same directory, preserves the previous valid copy as `sessions.json.bak`, renames the new file atomically and syncs the directory. A corrupt primary file stays untouched. The desktop recovery action shows the paths and backup status before restoring the last good copy.

The file is a JSON array. Optional runtime fields use Serde defaults so older sessions remain readable. Changes that can't be additive require a migration and fixtures.

## Build, test, and run

The repository pins Rust in [rust-toolchain.toml](rust-toolchain.toml) and dependencies in [Cargo.lock](Cargo.lock). Install Node.js for the frontend tests. Debian and Ubuntu also need these desktop packages.

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential libgtk-3-dev libwebkit2gtk-4.1-dev \
  libayatana-appindicator3-dev librsvg2-dev patchelf
```

On Windows, install Rust, Microsoft C++ Build Tools and WebView2 as described in the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/#windows).

Build all workspace members from the lockfile.

```bash
cargo build --locked --release --workspace
```

The Linux binaries are `target/release/grok-chat` and `target/release/grok-chat-desktop`. Windows adds `.exe`. These Make targets run from the repository root.

```bash
make build        # release build
make test         # Rust workspace and frontend tests
make run          # Grok CLI / optional xAI API terminal app
make run-desktop  # desktop app
make install      # local desktop launchers
```

CI runs Rust and frontend tests on Ubuntu 24.04 and Windows. Release builds run on the target operating system. The [distribution plan](docs/DISTRIBUTION.md) covers package inspection, the local Flatpak recipe and the remaining Snap and Flathub requirements. [AppImageHub accepted the listing](https://github.com/AppImage/appimage.github.io/pull/3790) on September 26, 2026. GitHub hosts the files.

## Architecture

The Tauri desktop app (`grok-chat-desktop`) and ratatui terminal (`grok-chat`) share `grok-chat-core`. Each provider module handles its own command construction and parsing. The adapters report text, thoughts, session updates, completion and errors through a common stream. This keeps cancellation and streaming consistent.

The packaged Tauri shell and native preview share `desktop/backend` for routes, models, messages, saved sessions and the Agents view. Local mode lives in `core/src/local`.

## Native desktop app (preview)

The packaged desktop still uses Tauri. This branch also includes a Rust window in [`desktop/app`](desktop/app/) built on [Wisp](https://github.com/draconitic-labs/wisp). Both windows use [the same backend](desktop/backend/).

```bash
cargo run --locked --release -p consilium-app            # the window
cargo run --locked --release -p consilium-app -- --still # the art held still
cargo run --locked --release -p consilium-app -- --shots shots/
```

The [CPU renderer](desktop/field/) draws the background. The field changes when you send a message or select an agent. Use `--still` to stop the motion. The window also respects your desktop's reduced-motion preference.

`--shots <dir>` renders every view as a PNG using sample content. It needs no display, providers or saved chats. The icon and mark are in [`desktop/icons/cluster/`](desktop/icons/cluster/).

**Chat** lists saved conversations on the left. Choose the route, model and effort under the composer. **Tools** enables agent mode.

**Agents** shows active Claude Code and Codex sessions and their subagents on Linux. It reads the session files in `~/.claude/sessions`, `~/.claude/projects` and `~/.codex/sessions`. Select a session to follow its messages, reasoning and tool calls. Messages reach Claude Code through the cross-session inbox, which cannot approve permission prompts. Codex receives them through its app-server daemon.

**+ Claude Code** and **+ Codex** open a terminal in your chosen folder. Konsole requires “Enable the security sensitive parts of the DBus API” for typing into tabs. This setting lets every program in your session type into Konsole. Leave it off unless you need it.

### Local mode

Select **Local agent** to use Consilium's own model runner. It keeps the conversation when you switch routes. Profiles for Qwen 4, Qwen 3.8, Inkling 2 Mini, Gemma and other models adjust sampling and reasoning levels. The runner detects loops, repairs tool calls, discourages repeated calls and keeps history compatible with prompt caching.

The model picker lists files and running engines.

- **Files.** By default, Consilium looks for GGUF files in `~/models`, `~/Models`, llama.cpp's cache and LM Studio's model folders. Set `CONSILIUM_MODEL_DIRS` for other locations. Sending the first message starts `llama-server` on a free local port or launches the engine in `CONSILIUM_LOCAL_ENGINE`.
- **Running engines.** Consilium checks local ports 8080, 11434, 1234, 8000, 5000, 8081 and 8888. You can also list endpoints in `CONSILIUM_LOCAL_ENDPOINTS`.

On Linux with systemd, a managed engine runs in a user scope capped at 80% of memory by default. Logs go to `~/.cache/consilium`. The engine stops when Consilium exits unless `CONSILIUM_LOCAL_KEEP_SERVER` is set.

For a custom engine command, use placeholders such as `CONSILIUM_LOCAL_ENGINE="/opt/engine/serve --model {model} --port {port} --context {context}"`. Engines must support OpenAI-style `GET /v1/models` and streaming `POST /v1/chat/completions` with tools.

Requests can include `reasoning_effort` and `reasoning_budget_tokens`. An optional `GET /v1/engine` response reports `context_tokens`, `reasoning_levels` and `controls`. If `controls` lists `reasoning_end`, `POST /v1/chat/completions/control` accepts the request `id` and `"action": "reasoning_end"` to end a reasoning block mid-stream. For llama.cpp, Consilium reads `GET /props` and `timings`.

| Variable | Default | Purpose |
|---|---|---|
| `CONSILIUM_LOCAL_ENGINE` | `llama-server` | Command that serves one model file, with `{model}`, `{port}`, `{context}` |
| `CONSILIUM_LOCAL_FORMATS` | `gguf` | Model file types the engine loads |
| `CONSILIUM_MODEL_DIRS` | model locations above | Folders to search for model files, separated like `PATH` |
| `CONSILIUM_LOCAL_MODEL` | first found | `file:/path/model.gguf` or `http://host:port#model` |
| `CONSILIUM_LOCAL_ENDPOINTS` | none | Comma-separated base URLs of engines you run |
| `CONSILIUM_LOCAL_CONTEXT` | per model | Context length for an engine Consilium starts |
| `CONSILIUM_LOCAL_MEMORY_MAX` | 80% of memory | Memory cap for that engine's scope |
| `CONSILIUM_LOCAL_NO_SCOPE` | unset | Start the engine outside a systemd scope |
| `CONSILIUM_LOCAL_KEEP_SERVER` | unset | Keep the model loaded after Consilium exits |
| `CONSILIUM_LLAMA_SERVER`, `CONSILIUM_LLAMA_ARGS` | `llama-server` on `PATH` | The llama.cpp binary and extra flags |
| `CONSILIUM_LOCAL_WORKSPACE` | a scratch folder | The folder the local agent's tools may change (never home itself) |
| `CONSILIUM_LOCAL_READ` | none | More folders the agent may read, separated like `PATH` |
| `CONSILIUM_LOCAL_NETWORK` | unset | `1` lets the agent's sandboxed commands use the network |
| `CONSILIUM_LOCAL_UNSANDBOXED` | unset | `1` runs shell commands without a sandbox where none is available |

### What the local agent may do

**Tools run without approval prompts.** A model can use `bash`, `read_file`, `write_file`, `edit_file`, `search` and `list_dir`. Treat files, command output and engine replies as untrusted inputs. Review changes before building or running anything outside the sandbox.

- **Workspace.** The agent can modify one directory, set by `CONSILIUM_LOCAL_WORKSPACE`. The default is an empty scratch directory in `~/.cache/consilium`. The workspace cannot be your home directory or one of its ancestors.
- **Protected files.** Existing `.git` directories, model folders and settings such as `CLAUDE.md`, `AGENTS.md`, `.claude`, `.codex`, `.mcp.json` and `.vscode` stay read-only. The agent cannot see `.env` files, apart from `.env.example`. File tools refuse protected names. Shell commands may still create a protected name that was absent.
- **Read access.** The rest of your home directory stays hidden except for read-only toolchains (`~/.cargo`, `~/.rustup`, `~/.local/bin`, `~/go`, `~/.nvm` and similar paths), Git settings and directories added through `CONSILIUM_LOCAL_READ`. System files outside home remain readable. Private keys, `~/.ssh`, `~/.gnupg`, cloud and provider logins, registry tokens and Consilium settings with API keys stay hidden even under visible directories.
- **Shell.** [Bubblewrap](https://github.com/containers/bubblewrap) enforces this file view. It replaces `/run` and `/tmp`, isolates processes and users, blocks further user namespaces, clears the environment and removes access to the session bus and network by default. Output is capped in memory.
- **Fallbacks.** Without bubblewrap, including on macOS, Windows and some containers, search stays inside the workspace and shell commands are refused. `CONSILIUM_LOCAL_UNSANDBOXED=1` permits commands without that isolation. `CONSILIUM_LOCAL_NETWORK=1` grants network access, including local services and, on X11, the display. Use either override only for trusted work.
- **Command checks.** A text check rejects obvious deletion, privilege changes, Git pushes or discarded work, disk writes and system shutdown. It catches mistakes. The sandbox enforces the limits. A tool call written as text runs only at the end of a reply outside a code block.
- **Engine identity.** On Linux, Consilium checks socket ownership before each request to an automatically discovered local port. It trusts endpoints explicitly listed in `CONSILIUM_LOCAL_ENDPOINTS`. It refuses other destinations, including unexpected addresses from saved chats. The engine receives no inherited API keys.

## Contributing and support

See [CONTRIBUTING.md](CONTRIBUTING.md) for build and release checks. Cover provider changes with parser or fake-CLI tests. Keep the project free of first-party telemetry, advertisements, licence checks, mandatory hosted services and paid feature gates.

[Patreon](https://www.patreon.com/c/zach457) supports the project. Everyone receives the same build and features.

## License

Consilium uses the [Apache License 2.0](LICENSE). Third-party software, services and weights retain their own terms.

[Third-party notices](THIRD_PARTY_NOTICES.txt) record package versions, declared licences, Cargo sources and available author and repository details for locked dependencies. For Linux and Windows desktop releases they include licence, copyright, attribution and notice materials. The current inventory covers seven packages with checksum-pinned fallback files and 17 with reviewed attribution supplements.

The bundled assets include Inter, Space Grotesk, Geist Mono and JetBrains Mono fonts under the SIL Open Font License 1.1 and MIT-licensed noise functions. [The asset manifest](packaging/bundled-assets.json) records the hashes. Run `packaging/generate-third-party-notices.sh --check` to catch stale metadata, changes in reviewed materials, gaps in coverage or unresolved packages.
