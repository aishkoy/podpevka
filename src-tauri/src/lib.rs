mod applog;
mod listcache;
mod lrc;
mod lyrics;
mod source;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tokio::sync::Mutex;

use listcache::ListCache;
use lyrics::{Lyrics, LyricsService};
use source::spotify::{self, Spotify};
use source::{MusicSource, Playback, PlayerCommand, TrackInfo};

/// Сколько следующих треков очереди подгружать заранее.
const PREFETCH_AHEAD: usize = 3;
/// Как часто спрашивать Spotify, что играет: пока музыка идёт — часто, ради
/// синхронизации; на паузе и без плеера — реже, чтобы не тратить лимит запросов.
/// Если музыку включили с телефона, текст оживёт с задержкой до POLL_PAUSED.
///
/// Между опросами текст движется по часам компьютера, так что редкий опрос
/// не делает караоке дёрганым — только перемотка на телефоне догоняется
/// с задержкой до POLL_PLAYING.
const POLL_PLAYING: Duration = Duration::from_secs(5);
const POLL_PAUSED: Duration = Duration::from_secs(10);
const POLL_IDLE: Duration = Duration::from_secs(15);
/// Сколько живут списки, если трек не меняется: очередь можно поправить
/// с телефона, а «недавно прослушанное» без смены трека почти не меняется.
const QUEUE_TTL: Duration = Duration::from_secs(120);
const RECENT_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Settings {
    spotify_client_id: Option<String>,
    /// Сдвиг текста относительно музыки для отдельных песен, мс.
    #[serde(default)]
    offsets: HashMap<String, i64>,
    #[serde(default)]
    appearance: Appearance,
}

/// Как выглядит текст поверх экрана.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Appearance {
    /// Цвет закрашивания, `#RRGGBB`.
    accent: String,
    /// Чем текст отделяется от фона: `shadow` — тень, `outline` — обводка,
    /// `panel` — полупрозрачная подложка.
    backdrop: String,
    /// Мини-режим: только текущая строка.
    mini: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            accent: "#B9A6FF".into(),
            backdrop: "shadow".into(),
            mini: false,
        }
    }
}

impl Appearance {
    /// Подставляет значения по умолчанию вместо того, что прийти не должно.
    fn sanitized(mut self) -> Self {
        let hex = self.accent.len() == 7
            && self.accent.starts_with('#')
            && self.accent[1..].chars().all(|c| c.is_ascii_hexdigit());
        if !hex {
            self.accent = Appearance::default().accent;
        }
        if !["shadow", "outline", "panel"].contains(&self.backdrop.as_str()) {
            self.backdrop = Appearance::default().backdrop;
        }
        self
    }
}

struct AppState {
    spotify: Arc<Spotify>,
    lyrics: Arc<LyricsService>,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    last_playback: Mutex<Option<Playback>>,
    interactive: AtomicBool,
    queue: ListCache,
    recent: ListCache,
    /// Почему не удаётся узнать, что играет. None — всё в порядке.
    sync_error: Mutex<Option<String>>,
    /// Разбудить опрос раньше срока: после кнопок в приложении.
    poll_now: tokio::sync::Notify,
}

impl AppState {
    fn source(&self) -> Arc<dyn MusicSource> {
        self.spotify.clone()
    }

    async fn current_track_id(&self) -> Option<String> {
        self.last_playback
            .lock()
            .await
            .as_ref()
            .and_then(|p| p.track.as_ref())
            .map(|t| t.id.clone())
    }

    /// Очередь из кэша: её же берёт и подгрузка текстов, и меню.
    async fn queue(&self, force: bool) -> (Vec<TrackInfo>, Option<String>) {
        let track = self.current_track_id().await;
        let source = self.source();
        self.queue
            .get(
                track.as_deref(),
                force,
                || async move { source.queue().await },
            )
            .await
    }

    async fn recent(&self, force: bool) -> (Vec<TrackInfo>, Option<String>) {
        let track = self.current_track_id().await;
        let source = self.source();
        self.recent
            .get(
                track.as_deref(),
                force,
                || async move { source.recent().await },
            )
            .await
    }

    async fn save_settings(&self) {
        let s = self.settings.lock().await.clone();
        if let Some(dir) = self.settings_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&s) {
            let _ = std::fs::write(&self.settings_path, json);
        }
    }
}

type State<'a> = tauri::State<'a, Arc<AppState>>;

#[derive(Serialize, Clone)]
struct LyricsEvent {
    track_id: String,
    lyrics: Lyrics,
    offset_ms: i64,
}

#[derive(Serialize)]
struct Status {
    source: &'static str,
    authorized: bool,
    client_id: Option<String>,
    redirect_uri: &'static str,
}

#[derive(Serialize)]
struct LibraryItem {
    track: TrackInfo,
    /// synced | plain | instrumental | not_found | null (ещё не загружен)
    lyrics: Option<&'static str>,
}

#[derive(Serialize)]
struct Library {
    queue: Vec<LibraryItem>,
    recent: Vec<LibraryItem>,
    /// Почему не загрузился список — чтобы не показывать молча пустоту.
    queue_error: Option<String>,
    recent_error: Option<String>,
}

fn lyrics_kind(l: &Lyrics) -> &'static str {
    match l {
        Lyrics::Synced { .. } => "synced",
        Lyrics::Plain { .. } => "plain",
        Lyrics::Instrumental => "instrumental",
        Lyrics::NotFound => "not_found",
    }
}

// ---------- Команды для интерфейса ----------

#[tauri::command]
async fn get_status(state: State<'_>) -> Result<Status, String> {
    Ok(Status {
        source: state.source().name(),
        authorized: state.spotify.is_authorized().await,
        client_id: state.settings.lock().await.spotify_client_id.clone(),
        redirect_uri: spotify::REDIRECT_URI,
    })
}

#[tauri::command]
async fn set_client_id(state: State<'_>, client_id: String) -> Result<(), String> {
    let id = Some(client_id.trim().to_string()).filter(|s| !s.is_empty());
    state.settings.lock().await.spotify_client_id = id.clone();
    state.save_settings().await;
    state.spotify.set_client_id(id).await;
    Ok(())
}

#[tauri::command]
async fn spotify_login(app: AppHandle, state: State<'_>) -> Result<(), String> {
    state
        .spotify
        .login(|url| {
            use tauri_plugin_opener::OpenerExt;
            if let Err(e) = app.opener().open_url(url, None::<&str>) {
                crate::applog::log!("не удалось открыть браузер: {e}");
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    let _ = app.emit("auth", true);
    Ok(())
}

#[tauri::command]
async fn spotify_logout(app: AppHandle, state: State<'_>) -> Result<(), String> {
    state.spotify.logout().await;
    *state.last_playback.lock().await = None;
    let _ = app.emit("auth", false);
    let _ = app.emit("playback", None::<Playback>);
    Ok(())
}

#[tauri::command]
async fn current_playback(state: State<'_>) -> Result<Option<Playback>, String> {
    Ok(state.last_playback.lock().await.clone())
}

#[tauri::command]
async fn lyrics_for(state: State<'_>, track: TrackInfo) -> Result<LyricsEvent, String> {
    let lyrics = state.lyrics.get(&track).await;
    let offset_ms = state
        .settings
        .lock()
        .await
        .offsets
        .get(&track.id)
        .copied()
        .unwrap_or(0);
    Ok(LyricsEvent {
        track_id: track.id,
        lyrics,
        offset_ms,
    })
}

#[tauri::command]
async fn library(state: State<'_>, force: Option<bool>) -> Result<Library, String> {
    let force = force.unwrap_or(false);
    let ((queue, queue_error), (recent, recent_error)) =
        tokio::join!(state.queue(force), state.recent(force));
    let mut out = Library {
        queue: vec![],
        recent: vec![],
        queue_error,
        recent_error,
    };
    for (tracks, dest) in [(queue, &mut out.queue), (recent, &mut out.recent)] {
        for track in tracks.into_iter().take(10) {
            let lyrics = state
                .lyrics
                .cached(&track.id)
                .await
                .map(|l| lyrics_kind(&l));
            dest.push(LibraryItem { track, lyrics });
        }
    }
    Ok(out)
}

#[tauri::command]
async fn player_control(state: State<'_>, command: PlayerCommand) -> Result<(), String> {
    state
        .source()
        .control(command)
        .await
        .map_err(|e| e.to_string())?;
    poll_soon(state.inner().clone());
    Ok(())
}

/// Включить трек из очереди сразу, не пролистывая те, что перед ним.
#[tauri::command]
async fn play_from_queue(state: State<'_>, track: TrackInfo) -> Result<(), String> {
    // Вместе с треком отдаём то, что шло за ним, иначе после него будет тишина.
    let mut tracks = state.queue.cached().await;
    match tracks.iter().position(|t| t.id == track.id) {
        Some(i) => drop(tracks.drain(..i)),
        // Очередь успела обновиться — включаем хотя бы сам трек.
        None => tracks = vec![track],
    }
    state
        .source()
        .play_tracks(&tracks)
        .await
        .map_err(|e| e.to_string())?;
    poll_soon(state.inner().clone());
    Ok(())
}

/// Spotify применяет команду не мгновенно — спросим его чуть позже.
fn poll_soon(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        state.poll_now.notify_one();
    });
}

#[tauri::command]
async fn get_appearance(state: State<'_>) -> Result<Appearance, String> {
    Ok(state.settings.lock().await.appearance.clone())
}

#[tauri::command]
async fn set_appearance(
    app: AppHandle,
    state: State<'_>,
    appearance: Appearance,
) -> Result<Appearance, String> {
    let appearance = appearance.sanitized();
    state.settings.lock().await.appearance = appearance.clone();
    state.save_settings().await;
    let _ = app.emit("appearance", &appearance);
    Ok(appearance)
}

async fn toggle_mini(app: AppHandle) {
    let state = app.state::<Arc<AppState>>().inner().clone();
    let appearance = {
        let mut s = state.settings.lock().await;
        s.appearance.mini = !s.appearance.mini;
        s.appearance.clone()
    };
    state.save_settings().await;
    let _ = app.emit("appearance", &appearance);
}

#[tauri::command]
async fn set_offset(state: State<'_>, track_id: String, offset_ms: i64) -> Result<(), String> {
    {
        let mut s = state.settings.lock().await;
        if offset_ms == 0 {
            s.offsets.remove(&track_id);
        } else {
            s.offsets.insert(track_id, offset_ms);
        }
    }
    state.save_settings().await;
    Ok(())
}

#[tauri::command]
fn show_overlay(app: AppHandle) -> Result<(), String> {
    let overlay = overlay_window(&app)?;
    place_bottom_center(&overlay);
    overlay.show().map_err(|e| e.to_string())?;
    let state = app.state::<Arc<AppState>>();
    apply_interactive(&app, state.interactive.load(Ordering::Relaxed));
    Ok(())
}

#[tauri::command]
fn hide_overlay(app: AppHandle) -> Result<(), String> {
    overlay_window(&app)?.hide().map_err(|e| e.to_string())
}

#[tauri::command]
fn open_menu(app: AppHandle) -> Result<(), String> {
    let main = app.get_webview_window("main").ok_or("нет главного окна")?;
    main.show().map_err(|e| e.to_string())?;
    main.unminimize().map_err(|e| e.to_string())?;
    main.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_interactive(app: AppHandle, interactive: bool) {
    apply_interactive(&app, interactive);
}

// ---------- Окно оверлея ----------

fn overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window("overlay")
        .ok_or_else(|| "нет окна оверлея".to_string())
}

/// В обычном режиме окно «сквозное»: мышь кликает в окна под ним.
/// В интерактивном (Ctrl+Shift+L) окно ловит мышь и показывает кнопки.
fn apply_interactive(app: &AppHandle, interactive: bool) {
    let state = app.state::<Arc<AppState>>();
    state.interactive.store(interactive, Ordering::Relaxed);
    if let Ok(overlay) = overlay_window(app) {
        let _ = overlay.set_ignore_cursor_events(!interactive);
        if interactive {
            let _ = overlay.set_focus();
        }
    }
    let _ = app.emit("overlay-interactive", interactive);
}

fn place_bottom_center(window: &WebviewWindow) {
    let Ok(Some(monitor)) = window
        .current_monitor()
        .or_else(|_| window.primary_monitor())
    else {
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    let area = monitor.work_area();
    let x = area.position.x + (area.size.width as i32 - size.width as i32) / 2;
    let y = area.position.y + area.size.height as i32 - size.height as i32 - 40;
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

// ---------- Опрос плеера ----------

/// Время от времени (см. next_poll_delay) спрашиваем источник, что играет, и рассылаем окнам.
/// При смене трека загружаем текст и заранее подтягиваем тексты из очереди.
async fn poll_loop(app: AppHandle, state: Arc<AppState>) {
    let mut last_track: Option<String> = None;
    let mut was_authorized = state.spotify.is_authorized().await;

    loop {
        let authorized = state.spotify.is_authorized().await;
        if authorized != was_authorized {
            let _ = app.emit("auth", authorized);
            was_authorized = authorized;
        }
        if !authorized {
            last_track = None;
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }

        let source = state.source();
        let mut delay = POLL_PLAYING;
        let result = source.playback().await;
        let problem = match &result {
            Ok(_) => None,
            Err(source::SourceError::RateLimited(secs)) => Some(format!(
                "Spotify временно ограничил запросы этого приложения. Синхронизация продолжится через {}",
                listcache::human_wait(Duration::from_secs(*secs))
            )),
            Err(source::SourceError::NotAuthorized) => {
                Some("Spotify не принял вход — выйди из Spotify в меню и войди заново".into())
            }
            Err(e) => Some(format!("Не получается связаться со Spotify: {e}")),
        };
        set_sync_error(&app, &state, problem).await;
        match result {
            Ok(pb) => {
                delay = next_poll_delay(pb.as_ref());
                *state.last_playback.lock().await = pb.clone();
                let _ = app.emit("playback", &pb);

                let track = pb.and_then(|p| p.track);
                let track_id = track.as_ref().map(|t| t.id.clone());
                if track_id != last_track {
                    last_track = track_id;
                    if let Some(track) = track {
                        tauri::async_runtime::spawn(load_lyrics(app.clone(), state.clone(), track));
                    }
                }
            }
            Err(source::SourceError::RateLimited(secs)) => delay = Duration::from_secs(secs),
            Err(source::SourceError::NotAuthorized) => {}
            Err(e) => {
                crate::applog::log!("playback: {e}");
                delay = Duration::from_secs(3);
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = state.poll_now.notified() => {}
        }
    }
}

/// Горячие клавиши живут в главном потоке Windows. Если через час-другой
/// они «пропадают», это либо занятый главный поток, либо Windows/другая
/// программа сняла регистрацию. Раз в 2 минуты проверяем, что главный поток
/// отвечает (и пишем в журнал, если нет), а раз в 10 минут заново
/// регистрируем клавиши — это ничего не ломает, если с ними всё в порядке.
async fn shortcut_watchdog(app: AppHandle, shortcuts: Vec<Shortcut>) {
    let mut tick: u64 = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(120)).await;
        tick += 1;

        let started = std::time::Instant::now();
        let (tx, rx) = tokio::sync::oneshot::channel();
        if app
            .run_on_main_thread(move || {
                let _ = tx.send(());
            })
            .is_err()
        {
            applog::log!("watchdog: главный поток недоступен");
            continue;
        }
        match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(_) if started.elapsed() > Duration::from_millis(500) => {
                applog::log!(
                    "watchdog: главный поток ответил через {} мс",
                    started.elapsed().as_millis()
                );
            }
            Ok(_) => {}
            Err(_) => {
                applog::log!(
                    "watchdog: главный поток не отвечает больше 10 с — клавиши не будут работать"
                );
                continue;
            }
        }

        if tick.is_multiple_of(5) {
            let gs = app.global_shortcut();
            for sc in &shortcuts {
                let _ = gs.unregister(*sc);
                if let Err(e) = gs.register(*sc) {
                    applog::log!("watchdog: не удалось заново занять {sc}: {e}");
                }
            }
        }
    }
}

/// Когда снова спросить Spotify: пока играет — раз в POLL_PLAYING, но если
/// песня кончится раньше, то сразу после её конца, чтобы следующий трек и его
/// текст подхватились без паузы.
fn next_poll_delay(pb: Option<&Playback>) -> Duration {
    match pb {
        Some(p) if p.is_playing => {
            let left = p
                .track
                .as_ref()
                .map(|t| t.duration_ms.saturating_sub(p.progress_ms))
                .unwrap_or(u64::MAX);
            POLL_PLAYING
                .min(Duration::from_millis(left.saturating_add(400)))
                .max(Duration::from_millis(500))
        }
        Some(_) => POLL_PAUSED,
        None => POLL_IDLE,
    }
}

async fn set_sync_error(app: &AppHandle, state: &AppState, problem: Option<String>) {
    let mut current = state.sync_error.lock().await;
    if *current != problem {
        if let Some(p) = &problem {
            crate::applog::log!("синхронизация: {p}");
        }
        *current = problem.clone();
        let _ = app.emit("sync_error", problem);
    }
}

#[tauri::command]
async fn get_sync_error(state: State<'_>) -> Result<Option<String>, String> {
    Ok(state.sync_error.lock().await.clone())
}

async fn load_lyrics(app: AppHandle, state: Arc<AppState>, track: TrackInfo) {
    let lyrics = state.lyrics.get(&track).await;
    let offset_ms = state
        .settings
        .lock()
        .await
        .offsets
        .get(&track.id)
        .copied()
        .unwrap_or(0);
    let _ = app.emit(
        "lyrics",
        LyricsEvent {
            track_id: track.id.clone(),
            lyrics,
            offset_ms,
        },
    );

    // Текущий трек готов — теперь тексты следующих песен, чтобы при
    // переключении не было паузы.
    let (queue, _) = state.queue(false).await;
    for next in queue
        .into_iter()
        .filter(|t| t.id != track.id)
        .take(PREFETCH_AHEAD)
    {
        state.lyrics.get(&next).await;
    }
}

// ---------- Запуск ----------

#[cfg(test)]
mod tests {
    use super::Appearance;

    #[test]
    fn appearance_rejects_bad_values() {
        let bad = Appearance {
            accent: "red; x".into(),
            backdrop: "neon".into(),
            mini: true,
        };
        let fixed = bad.sanitized();
        assert_eq!(fixed.accent, "#B9A6FF");
        assert_eq!(fixed.backdrop, "shadow");
        assert!(fixed.mini);
        let good = Appearance {
            accent: "#7cf2c4".into(),
            backdrop: "panel".into(),
            mini: false,
        };
        assert_eq!(good.clone().sanitized(), good);
    }

    #[test]
    fn polls_rarely_but_catches_track_end() {
        use super::{Playback, next_poll_delay};
        use crate::source::TrackInfo;
        use std::time::Duration;
        let pb = |progress_ms, is_playing| Playback {
            source: "spotify",
            track: Some(TrackInfo {
                id: "t".into(),
                title: "t".into(),
                artists: vec![],
                album: String::new(),
                duration_ms: 200_000,
                image_url: None,
            }),
            progress_ms,
            is_playing,
            device: None,
            sampled_at_ms: 0,
        };
        assert_eq!(
            next_poll_delay(Some(&pb(10_000, true))),
            Duration::from_secs(5)
        );
        assert_eq!(
            next_poll_delay(Some(&pb(198_000, true))),
            Duration::from_millis(2_400)
        );
        assert_eq!(
            next_poll_delay(Some(&pb(200_000, true))),
            Duration::from_millis(500)
        );
        assert_eq!(
            next_poll_delay(Some(&pb(10_000, false))),
            Duration::from_secs(10)
        );
        assert_eq!(next_poll_delay(None), Duration::from_secs(15));
    }

    #[test]
    fn old_settings_file_still_loads() {
        let s: super::Settings = serde_json::from_str(r#"{"spotify_client_id":"abc"}"#).unwrap();
        assert_eq!(s.appearance, Appearance::default());
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let toggle_interactive = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyL);
    let toggle_overlay = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyH);
    let toggle_mini_key = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyM);

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    crate::applog::log!("клавиша: {shortcut}");
                    if shortcut == &toggle_interactive {
                        let on = app
                            .state::<Arc<AppState>>()
                            .interactive
                            .load(Ordering::Relaxed);
                        apply_interactive(app, !on);
                    } else if shortcut == &toggle_overlay {
                        if let Ok(w) = overlay_window(app) {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                            } else {
                                let _ = show_overlay(app.clone());
                            }
                        }
                    } else if shortcut == &toggle_mini_key {
                        tauri::async_runtime::spawn(toggle_mini(app.clone()));
                    }
                })
                .build(),
        )
        .setup(move |app| {
            if let Ok(dir) = app.path().app_log_dir() {
                applog::init(&dir);
            }
            let config_dir = app.path().app_config_dir()?;
            let cache_dir = app.path().app_cache_dir()?;
            let settings_path = config_dir.join("settings.json");
            let mut settings: Settings = std::fs::read(&settings_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            if settings.spotify_client_id.is_none() {
                settings.spotify_client_id = std::env::var("SPOTIFY_CLIENT_ID").ok();
            }

            let http = reqwest::Client::builder()
                .user_agent(concat!(
                    "Podpevka/",
                    env!("CARGO_PKG_VERSION"),
                    " (lyrics overlay)"
                ))
                .timeout(Duration::from_secs(10))
                .build()?;

            let state = Arc::new(AppState {
                spotify: Arc::new(Spotify::new(
                    http.clone(),
                    settings.spotify_client_id.clone(),
                    config_dir,
                )),
                lyrics: Arc::new(LyricsService::new(http, cache_dir)),
                settings: Mutex::new(settings),
                settings_path,
                last_playback: Mutex::new(None),
                interactive: AtomicBool::new(false),
                queue: ListCache::new(QUEUE_TTL),
                recent: ListCache::new(RECENT_TTL),
                sync_error: Mutex::new(None),
                poll_now: tokio::sync::Notify::new(),
            });
            app.manage(state.clone());

            // На Wayland глобальные клавиши могут быть недоступны — это не повод падать.
            for sc in [toggle_interactive, toggle_overlay, toggle_mini_key] {
                if let Err(e) = app.global_shortcut().register(sc) {
                    crate::applog::log!("горячая клавиша не зарегистрирована: {e}");
                }
            }

            tauri::async_runtime::spawn(poll_loop(app.handle().clone(), state));
            tauri::async_runtime::spawn(shortcut_watchdog(
                app.handle().clone(),
                vec![toggle_interactive, toggle_overlay, toggle_mini_key],
            ));

            // Окна создаём только теперь, когда состояние готово: иначе первые
            // запросы интерфейса приходят раньше и падают («state not managed»).
            for config in app.config().app.windows.clone() {
                WebviewWindowBuilder::from_config(app.handle(), &config)?.build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            set_client_id,
            spotify_login,
            spotify_logout,
            current_playback,
            lyrics_for,
            library,
            player_control,
            play_from_queue,
            set_offset,
            get_appearance,
            set_appearance,
            show_overlay,
            hide_overlay,
            open_menu,
            set_interactive,
            get_sync_error,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
