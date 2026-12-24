//! Spotify: вход через OAuth (Authorization Code + PKCE, без секрета клиента)
//! и официальный Web API для состояния плеера, очереди и управления.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use rand::distr::Alphanumeric;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use super::{Device, MusicSource, Playback, PlayerCommand, SourceError, TrackInfo};

const AUTH_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const API: &str = "https://api.spotify.com/v1";
/// Должен совпадать с Redirect URI в настройках приложения на developer.spotify.com.
pub const REDIRECT_URI: &str = "http://127.0.0.1:8888/callback";
const CALLBACK_ADDR: &str = "127.0.0.1:8888";
const SCOPES: &str = "user-read-playback-state user-modify-playback-state \
                      user-read-currently-playing user-read-recently-played";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Token {
    access_token: String,
    refresh_token: String,
    /// Unix-время (с), когда access_token перестанет работать.
    expires_at: u64,
}

pub struct Spotify {
    http: reqwest::Client,
    client_id: Mutex<Option<String>>,
    token: Mutex<Option<Token>>,
    token_path: PathBuf,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

impl Spotify {
    pub fn new(http: reqwest::Client, client_id: Option<String>, config_dir: PathBuf) -> Self {
        let token_path = config_dir.join("spotify_token.json");
        let token = std::fs::read(&token_path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Token>(&b).ok());
        Self {
            http,
            client_id: Mutex::new(client_id),
            token: Mutex::new(token),
            token_path,
        }
    }

    pub async fn set_client_id(&self, id: Option<String>) {
        *self.client_id.lock().await = id;
    }

    /// Открывает страницу входа Spotify в браузере и ждёт, пока пользователь
    /// разрешит доступ. Браузер вернётся на 127.0.0.1:8888 с кодом.
    pub async fn login(&self, open_browser: impl FnOnce(String)) -> Result<(), SourceError> {
        let client_id = self
            .client_id
            .lock()
            .await
            .clone()
            .ok_or_else(|| SourceError::Other("не указан Client ID приложения Spotify".into()))?;

        let verifier: String = rand::rng().sample_iter(&Alphanumeric).take(64).map(char::from).collect();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state: String = rand::rng().sample_iter(&Alphanumeric).take(16).map(char::from).collect();

        let mut url = url::Url::parse(AUTH_URL).expect("valid url");
        url.query_pairs_mut()
            .append_pair("client_id", &client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", REDIRECT_URI)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("scope", SCOPES)
            .append_pair("state", &state);

        // Слушаем порт до открытия браузера, чтобы не пропустить ответ.
        let listener = TcpListener::bind(CALLBACK_ADDR)
            .await
            .map_err(|e| SourceError::Other(format!("порт 8888 занят: {e}")))?;
        open_browser(url.to_string());

        let code = tokio::time::timeout(Duration::from_secs(300), wait_for_code(listener, &state))
            .await
            .map_err(|_| SourceError::Other("вход не завершён за 5 минут".into()))??;

        let resp: TokenResponse = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", REDIRECT_URI),
                ("client_id", client_id.as_str()),
                ("code_verifier", verifier.as_str()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let token = Token {
            access_token: resp.access_token,
            refresh_token: resp
                .refresh_token
                .ok_or_else(|| SourceError::Other("Spotify не вернул refresh_token".into()))?,
            expires_at: now_secs() + resp.expires_in.saturating_sub(60),
        };
        self.save_token(Some(token)).await;
        Ok(())
    }

    pub async fn logout(&self) {
        self.save_token(None).await;
    }

    async fn save_token(&self, token: Option<Token>) {
        match &token {
            Some(t) => {
                if let Some(dir) = self.token_path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Ok(json) = serde_json::to_vec_pretty(t) {
                    let _ = std::fs::write(&self.token_path, json);
                }
            }
            None => {
                let _ = std::fs::remove_file(&self.token_path);
            }
        }
        *self.token.lock().await = token;
    }

    async fn access_token(&self) -> Result<String, SourceError> {
        let current = self.token.lock().await.clone().ok_or(SourceError::NotAuthorized)?;
        if current.expires_at > now_secs() {
            return Ok(current.access_token);
        }
        let client_id = self.client_id.lock().await.clone().ok_or(SourceError::NotAuthorized)?;
        let resp = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", current.refresh_token.as_str()),
                ("client_id", client_id.as_str()),
            ])
            .send()
            .await?;
        if resp.status() == StatusCode::BAD_REQUEST || resp.status() == StatusCode::UNAUTHORIZED {
            // Доступ отозван — нужен новый вход.
            self.save_token(None).await;
            return Err(SourceError::NotAuthorized);
        }
        let resp: TokenResponse = resp.error_for_status()?.json().await?;
        let token = Token {
            access_token: resp.access_token.clone(),
            refresh_token: resp.refresh_token.unwrap_or(current.refresh_token),
            expires_at: now_secs() + resp.expires_in.saturating_sub(60),
        };
        self.save_token(Some(token)).await;
        Ok(resp.access_token)
    }

    async fn request(&self, method: Method, path: &str) -> Result<reqwest::Response, SourceError> {
        self.send(method, path, None).await
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<reqwest::Response, SourceError> {
        let token = self.access_token().await?;
        let mut req = self.http.request(method.clone(), format!("{API}{path}")).bearer_auth(token);
        if let Some(body) = body {
            req = req.json(&body);
        } else if method != Method::GET {
            // Spotify отвечает 411 на PUT/POST без Content-Length. Пустое тело
            // hyper считает отсутствующим и заголовок не ставит — задаём явно.
            req = req.header(reqwest::header::CONTENT_LENGTH, 0);
        }
        let resp = req.send().await?;
        match resp.status() {
            StatusCode::UNAUTHORIZED => Err(SourceError::NotAuthorized),
            StatusCode::FORBIDDEN => Err(SourceError::PremiumRequired),
            StatusCode::TOO_MANY_REQUESTS => {
                let secs = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(5);
                Err(SourceError::RateLimited(secs))
            }
            s if s.is_success() => Ok(resp),
            s => Err(SourceError::Other(format!("Spotify ответил {s}"))),
        }
    }
}

#[async_trait]
impl MusicSource for Spotify {
    fn name(&self) -> &'static str {
        "spotify"
    }

    async fn is_authorized(&self) -> bool {
        self.token.lock().await.is_some()
    }

    async fn playback(&self) -> Result<Option<Playback>, SourceError> {
        let started = now_ms();
        let resp = self.request(Method::GET, "/me/player?additional_types=track").await?;
        // Spotify считает позицию примерно посередине пути запроса. Если взять
        // момент получения ответа, текст отстаёт на половину времени запроса.
        let sampled_at_ms = started + now_ms().saturating_sub(started) / 2;
        if resp.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let state: PlayerState = resp.json().await?;
        Ok(Some(Playback {
            source: "spotify",
            track: state.item.map(Into::into),
            progress_ms: state.progress_ms.unwrap_or(0),
            is_playing: state.is_playing,
            device: state.device.map(|d| Device { name: d.name, kind: d.r#type }),
            sampled_at_ms,
        }))
    }

    async fn queue(&self) -> Result<Vec<TrackInfo>, SourceError> {
        let resp = self.request(Method::GET, "/me/player/queue").await?;
        if resp.status() == StatusCode::NO_CONTENT {
            return Ok(vec![]);
        }
        let q: QueueResponse = resp.json().await?;
        Ok(q.queue.into_iter().flatten().map(Into::into).collect())
    }

    async fn recent(&self) -> Result<Vec<TrackInfo>, SourceError> {
        let resp = self.request(Method::GET, "/me/player/recently-played?limit=20").await?;
        let body = resp.text().await?;
        let r: RecentResponse = serde_json::from_str(&body)
            .map_err(|e| SourceError::Other(format!("непонятный ответ Spotify о недавних треках: {e}")))?;
        let mut out: Vec<TrackInfo> = Vec::new();
        // Подкасты и удалённые треки приходят без track — их пропускаем.
        for item in r.items {
            let Some(track) = item.track else { continue };
            let t: TrackInfo = track.into();
            if !out.iter().any(|x| x.id == t.id) {
                out.push(t);
            }
        }
        Ok(out)
    }

    async fn control(&self, cmd: PlayerCommand) -> Result<(), SourceError> {
        let (method, path) = match cmd {
            PlayerCommand::Play => (Method::PUT, "/me/player/play".to_string()),
            PlayerCommand::Pause => (Method::PUT, "/me/player/pause".to_string()),
            PlayerCommand::Next => (Method::POST, "/me/player/next".to_string()),
            PlayerCommand::Previous => (Method::POST, "/me/player/previous".to_string()),
            PlayerCommand::Seek { position_ms } => {
                (Method::PUT, format!("/me/player/seek?position_ms={position_ms}"))
            }
        };
        self.request(method, &path).await.map(|_| ())
    }

    async fn play_tracks(&self, tracks: &[TrackInfo]) -> Result<(), SourceError> {
        let body = play_body(tracks)
            .ok_or_else(|| SourceError::Other("этот трек нельзя включить отсюда".into()))?;
        self.send(Method::PUT, "/me/player/play", Some(body)).await.map(|_| ())
    }
}

/// Адрес трека для Spotify. Локальные файлы через Web API не включить.
fn track_uri(track: &TrackInfo) -> Option<String> {
    let id = track.id.strip_prefix("spotify:")?;
    (!id.contains(':')).then(|| format!("spotify:track:{id}"))
}

/// Тело запроса «играть»: выбранный трек и то, что шло в очереди за ним.
/// `offset` нужен, чтобы при включённом перемешивании начать именно с выбранного.
fn play_body(tracks: &[TrackInfo]) -> Option<serde_json::Value> {
    let (first, rest) = tracks.split_first()?;
    let mut uris = vec![track_uri(first)?];
    uris.extend(rest.iter().filter_map(track_uri));
    Some(serde_json::json!({ "uris": uris, "offset": { "position": 0 } }))
}

/// Принимает один HTTP-запрос от браузера и достаёт из него `code`.
async fn wait_for_code(listener: TcpListener, expected_state: &str) -> Result<String, SourceError> {
    loop {
        let (mut socket, _) = listener.accept().await.map_err(|e| SourceError::Other(e.to_string()))?;
        let mut buf = vec![0u8; 8192];
        let n = socket.read(&mut buf).await.unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]);
        let target = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
        if !target.starts_with("/callback") {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
            continue;
        }
        let parsed = url::Url::parse(&format!("http://localhost{target}"))
            .map_err(|e| SourceError::Other(e.to_string()))?;
        let get = |k: &str| parsed.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());

        let (ok, result) = match (get("state"), get("code"), get("error")) {
            (Some(s), Some(code), _) if s == expected_state => (true, Ok(code)),
            (_, _, Some(err)) => (false, Err(SourceError::Other(format!("вход отменён: {err}")))),
            _ => (false, Err(SourceError::Other("неверный ответ от Spotify".into()))),
        };
        let body = if ok {
            "<h2>Готово! Вкладку можно закрыть и вернуться в Подпевку.</h2>"
        } else {
            "<h2>Не получилось войти. Вернитесь в Подпевку и попробуйте ещё раз.</h2>"
        };
        let page = format!(
            "<!doctype html><meta charset=utf-8><body style=\"font-family:sans-serif;padding:40px\">{body}</body>"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            page.len(),
            page
        );
        let _ = socket.write_all(resp.as_bytes()).await;
        return result;
    }
}

// ---- Ответы Spotify API ----

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Deserialize)]
struct PlayerState {
    device: Option<ApiDevice>,
    progress_ms: Option<u64>,
    #[serde(default)]
    is_playing: bool,
    item: Option<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiDevice {
    name: String,
    r#type: String,
}

#[derive(Deserialize)]
struct ApiTrack {
    id: Option<String>,
    uri: Option<String>,
    name: String,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    artists: Vec<ApiArtist>,
    album: Option<ApiAlbum>,
}

#[derive(Deserialize)]
struct ApiArtist {
    name: String,
}

#[derive(Deserialize)]
struct ApiAlbum {
    name: String,
    #[serde(default)]
    images: Vec<ApiImage>,
}

#[derive(Deserialize)]
struct ApiImage {
    url: String,
}

#[derive(Deserialize)]
struct QueueResponse {
    #[serde(default)]
    queue: Vec<Option<ApiTrack>>,
}

#[derive(Deserialize)]
struct RecentResponse {
    #[serde(default)]
    items: Vec<RecentItem>,
}

#[derive(Deserialize)]
struct RecentItem {
    track: Option<ApiTrack>,
}

impl From<ApiTrack> for TrackInfo {
    fn from(t: ApiTrack) -> Self {
        // Локальные файлы приходят без id — тогда опираемся на uri или название.
        let raw_id = t.id.or(t.uri).unwrap_or_else(|| format!("local:{}", t.name));
        let image_url = t.album.as_ref().and_then(|a| a.images.last().map(|i| i.url.clone()));
        TrackInfo {
            id: format!("spotify:{raw_id}"),
            title: t.name,
            artists: t.artists.into_iter().map(|a| a.name).collect(),
            album: t.album.map(|a| a.name).unwrap_or_default(),
            duration_ms: t.duration_ms,
            image_url,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_player_state_json() {
        let json = r#"{
            "device": {"name": "Мой телефон", "type": "Smartphone"},
            "progress_ms": 102000,
            "is_playing": true,
            "item": {
                "id": "abc", "uri": "spotify:track:abc", "name": "Песня",
                "duration_ms": 218000,
                "artists": [{"name": "А"}, {"name": "Б"}],
                "album": {"name": "Альбом", "images": [{"url": "big"}, {"url": "small"}]}
            }
        }"#;
        let state: PlayerState = serde_json::from_str(json).unwrap();
        let track: TrackInfo = state.item.unwrap().into();
        assert_eq!(track.id, "spotify:abc");
        assert_eq!(track.artists, vec!["А", "Б"]);
        assert_eq!(track.image_url.as_deref(), Some("small"));
        assert_eq!(state.device.unwrap().r#type, "Smartphone");
    }

    #[test]
    fn play_body_starts_with_chosen_track() {
        let track = |id: &str| TrackInfo {
            id: id.into(),
            title: String::new(),
            artists: vec![],
            album: String::new(),
            duration_ms: 0,
            image_url: None,
        };
        let local = "spotify:spotify:local:a:b:c:1";
        let body = play_body(&[track("spotify:b"), track(local), track("spotify:c")]).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "uris": ["spotify:track:b", "spotify:track:c"],
                "offset": { "position": 0 }
            })
        );
        // Локальный файл включить нельзя — не запускаем вместо него другой трек.
        assert!(play_body(&[track(local), track("spotify:c")]).is_none());
        assert!(play_body(&[]).is_none());
    }

    #[test]
    fn parses_recently_played_with_missing_tracks() {
        let json = r#"{"items": [
            {"track": {"id": "a", "name": "Песня", "duration_ms": 1000, "artists": [], "album": {"name": "А", "images": []}}},
            {"track": null}
        ]}"#;
        let r: RecentResponse = serde_json::from_str(json).unwrap();
        assert_eq!(r.items.len(), 2);
        assert!(r.items[1].track.is_none());
        let empty: RecentResponse = serde_json::from_str("{}").unwrap();
        assert!(empty.items.is_empty());
    }
}
