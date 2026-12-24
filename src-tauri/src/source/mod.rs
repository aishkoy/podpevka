//! Общий интерфейс «источник музыки». Spotify — первая реализация,
//! Яндекс Музыка подключится сюда же второй.

pub mod spotify;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackInfo {
    /// Идентификатор трека у источника, например `spotify:4uLU6hMCjMI75M1A2tKUQC`.
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u64,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playback {
    pub source: &'static str,
    pub track: Option<TrackInfo>,
    pub progress_ms: u64,
    pub is_playing: bool,
    pub device: Option<Device>,
    /// Когда получена позиция (Unix-время, мс). Интерфейс досчитывает
    /// позицию сам: `progress_ms + (сейчас - sampled_at_ms)`.
    pub sampled_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlayerCommand {
    Play,
    Pause,
    Next,
    Previous,
    Seek { position_ms: u64 },
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("нужно войти в аккаунт")]
    NotAuthorized,
    #[error("для управления воспроизведением нужен Premium")]
    PremiumRequired,
    #[error("слишком много запросов, повтор через {0} с")]
    RateLimited(u64),
    #[error("ошибка сети: {0}")]
    Network(String),
    #[error("{0}")]
    Other(String),
}

impl From<reqwest::Error> for SourceError {
    fn from(e: reqwest::Error) -> Self {
        SourceError::Network(error_chain(&e))
    }
}

/// Текст ошибки вместе со всеми причинами: у reqwest сама ошибка
/// («error sending request») ничего не объясняет, суть — в причинах.
pub fn error_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        msg.push_str(" → ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}

#[async_trait]
pub trait MusicSource: Send + Sync {
    fn name(&self) -> &'static str;
    async fn is_authorized(&self) -> bool;
    /// Что играет сейчас на любом устройстве аккаунта (в том числе на телефоне).
    /// `None`, если ничего не играет.
    async fn playback(&self) -> Result<Option<Playback>, SourceError>;
    /// Следующие треки в очереди.
    async fn queue(&self) -> Result<Vec<TrackInfo>, SourceError>;
    /// Недавно прослушанные треки.
    async fn recent(&self) -> Result<Vec<TrackInfo>, SourceError>;
    async fn control(&self, cmd: PlayerCommand) -> Result<(), SourceError>;
    /// Сразу включить первый трек списка, остальные — следом за ним.
    async fn play_tracks(&self, tracks: &[TrackInfo]) -> Result<(), SourceError>;
}
