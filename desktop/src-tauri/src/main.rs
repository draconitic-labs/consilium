#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The Tauri window around the web UI. Each command hands its work to
//! `consilium-backend` on a blocking thread, so the window never waits on a
//! provider, a model list or a disk write.

mod particles;

#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::{Arc, OnceLock};

use consilium_backend::{
    AppInfo, Backend, BackendEvent, ImageAttachment, Message, ModelInfo, OpenModelInfo,
    ProviderInfo, RouteDecision, RoutingProfile, SessionMeta, SessionStoreHealth, Status,
    StoredSession, StreamEvent,
};
use tauri::{AppHandle, Emitter, State};

#[derive(serde::Serialize)]
struct SmokeConfig {
    enabled: bool,
    prompt: String,
    provider: String,
    agent: bool,
    effort: String,
    session_id: String,
}

#[derive(Clone, serde::Serialize)]
struct ChatTextEvent {
    request_id: String,
    text: String,
}

#[derive(Clone, serde::Serialize)]
struct ChatDoneEvent {
    request_id: String,
}

/// Runs backend work on Tauri's blocking pool.
async fn run<T, F>(backend: &Backend, work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&Backend) -> Result<T, String> + Send + 'static,
{
    let backend = backend.clone();
    tauri::async_runtime::spawn_blocking(move || work(&backend))
        .await
        .map_err(|error| format!("backend task failed: {error}"))?
}

/// Forwards backend events to the page as the events it listens for.
fn emit_to_page(app: &AppHandle, event: BackendEvent) {
    let BackendEvent::Chat { request_id, event } = event else {
        return;
    };
    let _ = match event {
        StreamEvent::Token(text) => app.emit("chat-token", ChatTextEvent { request_id, text }),
        StreamEvent::Thought(text) => app.emit("chat-thought", ChatTextEvent { request_id, text }),
        StreamEvent::Error(text) => app.emit("chat-error", ChatTextEvent { request_id, text }),
        StreamEvent::Finished => app.emit("chat-finished", ChatDoneEvent { request_id }),
    };
}

#[tauri::command]
async fn status(backend: State<'_, Backend>) -> Result<Status, String> {
    run(&backend, |b| Ok(b.status())).await
}

#[tauri::command]
async fn send(
    request_id: String,
    messages: Vec<Message>,
    images: Vec<ImageAttachment>,
    agent: bool,
    backend: State<'_, Backend>,
) -> Result<(), String> {
    run(&backend, move |b| {
        b.send_message(request_id, messages, images, agent)
    })
    .await
}

#[tauri::command]
async fn interrupt(backend: State<'_, Backend>) -> Result<(), String> {
    run(&backend, |b| b.cancel()).await
}

#[tauri::command]
async fn new_session(backend: State<'_, Backend>) -> Result<Status, String> {
    run(&backend, |b| b.new_session()).await
}

#[tauri::command]
async fn resume_session(
    grok_session: Option<String>,
    agent: Option<bool>,
    effort: Option<String>,
    owner_provider: Option<String>,
    backend: State<'_, Backend>,
) -> Result<Status, String> {
    run(&backend, move |b| {
        b.resume_session(grok_session, agent, effort, owner_provider)
    })
    .await
}

#[tauri::command]
async fn set_model(model: String, backend: State<'_, Backend>) -> Result<Status, String> {
    run(&backend, move |b| b.set_model(&model)).await
}

#[tauri::command]
async fn restore_model_for_session(
    model: Option<String>,
    backend: State<'_, Backend>,
) -> Result<Status, String> {
    run(&backend, move |b| b.restore_model_for_session(model)).await
}

#[tauri::command]
async fn set_effort(effort: String, backend: State<'_, Backend>) -> Result<Status, String> {
    run(&backend, move |b| b.set_effort(&effort)).await
}

#[tauri::command]
async fn list_models(backend: State<'_, Backend>) -> Result<Vec<ModelInfo>, String> {
    run(&backend, |b| b.list_models()).await
}

#[tauri::command]
async fn list_providers(backend: State<'_, Backend>) -> Result<Vec<ProviderInfo>, String> {
    run(&backend, |b| Ok(b.list_providers())).await
}

#[tauri::command]
async fn list_routing_profiles(backend: State<'_, Backend>) -> Result<Vec<RoutingProfile>, String> {
    run(&backend, |b| Ok(b.list_routing_profiles())).await
}

#[tauri::command]
async fn routing_decision(
    agent: bool,
    backend: State<'_, Backend>,
) -> Result<RouteDecision, String> {
    run(&backend, move |b| Ok(b.routing_decision(agent))).await
}

#[tauri::command]
async fn set_routing_profile(
    profile_id: String,
    agent: bool,
    backend: State<'_, Backend>,
) -> Result<Status, String> {
    run(&backend, move |b| b.set_routing_profile(profile_id, agent)).await
}

#[tauri::command]
async fn list_open_models(backend: State<'_, Backend>) -> Result<Vec<OpenModelInfo>, String> {
    run(&backend, |b| Ok(b.list_open_models())).await
}

#[tauri::command]
async fn set_provider(provider_id: String, backend: State<'_, Backend>) -> Result<Status, String> {
    run(&backend, move |b| b.set_provider(&provider_id)).await
}

#[tauri::command]
async fn login_provider(
    provider_id: String,
    backend: State<'_, Backend>,
) -> Result<String, String> {
    run(&backend, move |b| b.login_provider(&provider_id)).await
}

#[tauri::command]
async fn list_sessions(backend: State<'_, Backend>) -> Result<Vec<SessionMeta>, String> {
    run(&backend, |b| b.list_sessions()).await
}

#[tauri::command]
async fn load_session(id: String, backend: State<'_, Backend>) -> Result<StoredSession, String> {
    run(&backend, move |b| b.load_session(&id)).await
}

#[tauri::command]
async fn save_session(session: StoredSession, backend: State<'_, Backend>) -> Result<(), String> {
    run(&backend, move |b| b.save_session(session)).await
}

#[tauri::command]
async fn delete_session(id: String, backend: State<'_, Backend>) -> Result<(), String> {
    run(&backend, move |b| b.delete_session(&id)).await
}

#[tauri::command]
async fn session_store_health(backend: State<'_, Backend>) -> Result<SessionStoreHealth, String> {
    run(&backend, |b| Ok(b.session_store_health())).await
}

#[tauri::command]
async fn restore_sessions_backup(backend: State<'_, Backend>) -> Result<usize, String> {
    run(&backend, |b| b.restore_sessions_backup()).await
}

/// Particle-field startup guard (see particles.rs): what the page should do now.
#[tauri::command]
fn particle_field_check(backend: State<Backend>) -> particles::ParticleCheck {
    particles::check(
        backend.session_store(),
        particles::disabled_by_env(std::env::var_os("CONSILIUM_PARTICLES").as_deref()),
        software_gl(),
    )
}

/// Whether GL will draw in software (see particles::software_gl). On Windows,
/// WebView2 reports the real renderer name to the page, which checks it there.
fn software_gl() -> bool {
    #[cfg(target_os = "linux")]
    {
        let gpu_device_present = Path::new("/dev/nvidia0").exists()
            || std::fs::read_dir("/dev/dri").is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
            });
        particles::software_gl(|key| std::env::var(key).ok(), gpu_device_present)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Records, synced to disk, that the page is about to create the WebGL context.
#[tauri::command]
fn particle_field_begin(backend: State<Backend>) -> Result<(), String> {
    particles::begin(backend.session_store())
}

/// Records that the context exists and the first frame was drawn.
#[tauri::command]
fn particle_field_finish(backend: State<Backend>) -> Result<(), String> {
    particles::finish(backend.session_store())
}

#[tauri::command]
async fn app_info(backend: State<'_, Backend>) -> Result<AppInfo, String> {
    run(&backend, |b| Ok(b.app_info())).await
}

/// Test instrumentation, active only with GROK_CHAT_SMOKE=1: the frontend
/// auto-sends one message on load and reports the streamed reply back so
/// an external harness can verify the full JS->Rust->backend->JS loop.
#[tauri::command]
fn smoke_mode() -> bool {
    std::env::var("GROK_CHAT_SMOKE").is_ok_and(|v| v == "1")
}

#[tauri::command]
fn smoke_config() -> SmokeConfig {
    SmokeConfig {
        enabled: smoke_mode(),
        prompt: std::env::var("GROK_CHAT_SMOKE_PROMPT")
            .unwrap_or_else(|_| "smoke test hello".to_string()),
        provider: std::env::var("GROK_CHAT_SMOKE_PROVIDER").unwrap_or_default(),
        agent: std::env::var("GROK_CHAT_SMOKE_AGENT").is_ok_and(|v| v == "1"),
        effort: std::env::var("GROK_CHAT_SMOKE_EFFORT").unwrap_or_default(),
        session_id: std::env::var("GROK_CHAT_SMOKE_SESSION_ID").unwrap_or_default(),
    }
}

#[tauri::command]
fn smoke_report(text: String, app: AppHandle) {
    println!("SMOKE_OK len={} text={:?}", text.chars().count(), text);
    app.exit(0);
}

/// On the NVIDIA driver, WebKitGTK's DMA-BUF renderer gives a blank window under
/// X11, and creating a WebGL context with it can hang inside NVIDIA's EGL (8 of
/// 70 Wayland launches froze with shared-memory DMA-BUF buffers, 0 of 70 with
/// the DMA-BUF renderer off). Turning that renderer off avoids both. A choice
/// the user already made in either variable is kept.
#[cfg(target_os = "linux")]
fn webkit_env_for_nvidia(
    nvidia_driver: bool,
    user_has_set: impl Fn(&str) -> bool,
) -> Option<(&'static str, &'static str)> {
    if !nvidia_driver
        || user_has_set("WEBKIT_DMABUF_RENDERER_FORCE_SHM")
        || user_has_set("WEBKIT_DISABLE_DMABUF_RENDERER")
    {
        return None;
    }
    Some(("WEBKIT_DISABLE_DMABUF_RENDERER", "1"))
}

fn main() {
    // Before any thread starts: WebKitGTK reads this when the window opens.
    #[cfg(target_os = "linux")]
    if let Some((key, value)) =
        webkit_env_for_nvidia(Path::new("/proc/driver/nvidia/version").exists(), |key| {
            std::env::var_os(key).is_some()
        })
    {
        std::env::set_var(key, value);
    }

    consilium_backend::run_helper_if_requested();

    // The page's events need the app handle, which exists once the window
    // does; the backend starts first so its configuration is read before
    // any thread starts.
    let app_slot: Arc<OnceLock<AppHandle>> = Arc::new(OnceLock::new());
    let backend = Backend::new({
        let app_slot = Arc::clone(&app_slot);
        move |event| {
            if let Some(app) = app_slot.get() {
                emit_to_page(app, event);
            }
        }
    });
    let on_exit = backend.clone();

    tauri::Builder::default()
        .setup(move |app| {
            let _ = app_slot.set(app.handle().clone());
            // window icon for X11 taskbars/alt-tab; GNOME Wayland instead
            // matches app_id -> grok-chat-desktop.desktop for the dock icon
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(icon) =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))
                {
                    let _ = window.set_icon(icon);
                }
            }
            Ok(())
        })
        .manage(backend)
        .invoke_handler(tauri::generate_handler![
            status,
            send,
            interrupt,
            new_session,
            resume_session,
            set_model,
            restore_model_for_session,
            set_effort,
            list_models,
            list_providers,
            list_routing_profiles,
            routing_decision,
            set_routing_profile,
            list_open_models,
            set_provider,
            login_provider,
            list_sessions,
            load_session,
            save_session,
            delete_session,
            session_store_health,
            restore_sessions_backup,
            particle_field_check,
            particle_field_begin,
            particle_field_finish,
            app_info,
            smoke_mode,
            smoke_config,
            smoke_report
        ])
        .build(tauri::generate_context!())
        .expect("failed to start Consilium")
        .run(move |_app, event| {
            // A local model can hold most of the GPU; free it with the app.
            if let tauri::RunEvent::Exit = event {
                on_exit.shutdown();
            }
        });
}

// The app's other tests live with its logic in desktop/backend.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn nvidia_driver_turns_off_the_dmabuf_renderer_unless_the_user_chose() {
        let none_set = |_: &str| false;
        assert_eq!(
            webkit_env_for_nvidia(true, none_set),
            Some(("WEBKIT_DISABLE_DMABUF_RENDERER", "1"))
        );
        assert_eq!(webkit_env_for_nvidia(false, none_set), None);
        for chosen in [
            "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
            "WEBKIT_DISABLE_DMABUF_RENDERER",
        ] {
            assert_eq!(
                webkit_env_for_nvidia(true, |key: &str| key == chosen),
                None,
                "{chosen}"
            );
        }
    }
}
