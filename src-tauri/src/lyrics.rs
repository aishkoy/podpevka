//! Тексты песен: загрузка из LRCLIB (lrclib.net) и кеш на диске.
//! Скачанный текст больше не запрашивается и доступен без интернета.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::lrc::{self, LyricLine};
use crate::source::TrackInfo;
use crate::source::spotify::now_ms;

const LRCLIB: &str = "https://lrclib.net/api";
/// Если текста не нашлось, через сутки пробуем снова: база LRCLIB пополняется.
const MISS_TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// Насколько длина трека в LRCLIB может отличаться от длины в Spotify.
const DURATION_TOLERANCE_S: f64 = 3.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Lyrics {
    /// Текст с таймкодами: можно показывать как караоке.
    Synced {
        lines: Vec<LyricLine>,
    },
    /// Только текст, без времени.
    Plain {
        lines: Vec<String>,
    },
    Instrumental,
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    fetched_at_ms: u64,
    lyrics: Lyrics,
}

pub struct LyricsService {
    http: reqwest::Client,
    dir: PathBuf,
    memory: Mutex<HashMap<String, CacheEntry>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibRecord {
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    instrumental: bool,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
}

impl LyricsService {
    pub fn new(http: reqwest::Client, cache_dir: PathBuf) -> Self {
        let dir = cache_dir.join("lyrics");
        let _ = std::fs::create_dir_all(&dir);
        Self {
            http,
            dir,
            memory: Mutex::new(HashMap::new()),
        }
    }

    /// Текст из кеша, если он там есть (без запросов в сеть).
    pub async fn cached(&self, track_id: &str) -> Option<Lyrics> {
        self.lookup(track_id).await.map(|e| e.lyrics)
    }

    /// Текст для трека: из кеша, иначе из LRCLIB.
    pub async fn get(&self, track: &TrackInfo) -> Lyrics {
        if let Some(entry) = self.lookup(&track.id).await {
            let expired_miss = matches!(entry.lyrics, Lyrics::NotFound)
                && now_ms().saturating_sub(entry.fetched_at_ms) > MISS_TTL_MS;
            if !expired_miss {
                return entry.lyrics;
            }
        }

        let lyrics = match self.fetch(track).await {
            Ok(l) => l,
            // Сеть недоступна — не запоминаем промах, попробуем позже.
            Err(e) => {
                crate::applog::log!(
                    "lyrics: {} — {}",
                    track.title,
                    crate::source::error_chain(&e)
                );
                return Lyrics::NotFound;
            }
        };
        self.store(&track.id, &lyrics).await;
        lyrics
    }

    async fn lookup(&self, track_id: &str) -> Option<CacheEntry> {
        if let Some(e) = self.memory.lock().await.get(track_id) {
            return Some(e.clone());
        }
        let bytes = tokio::fs::read(self.path_for(track_id)).await.ok()?;
        let entry: CacheEntry = serde_json::from_slice(&bytes).ok()?;
        self.memory
            .lock()
            .await
            .insert(track_id.to_string(), entry.clone());
        Some(entry)
    }

    async fn store(&self, track_id: &str, lyrics: &Lyrics) {
        let entry = CacheEntry {
            fetched_at_ms: now_ms(),
            lyrics: lyrics.clone(),
        };
        if let Ok(json) = serde_json::to_vec(&entry) {
            let _ = tokio::fs::write(self.path_for(track_id), json).await;
        }
        self.memory.lock().await.insert(track_id.to_string(), entry);
    }

    fn path_for(&self, track_id: &str) -> PathBuf {
        let safe: String = track_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{safe}.json"))
    }

    async fn fetch(&self, track: &TrackInfo) -> Result<Lyrics, reqwest::Error> {
        let artist = track.artists.first().cloned().unwrap_or_default();
        let duration_s = track.duration_ms as f64 / 1000.0;

        // 1. Точный запрос: исполнитель + название + альбом + длительность.
        let resp = self
            .http
            .get(format!("{LRCLIB}/get"))
            .query(&[
                ("artist_name", artist.as_str()),
                ("track_name", track.title.as_str()),
                ("album_name", track.album.as_str()),
                ("duration", &format!("{}", duration_s.round() as u64)),
            ])
            .timeout(Duration::from_secs(8))
            .send()
            .await?;
        if resp.status().is_success() {
            let rec: LrclibRecord = resp.json().await?;
            if let Some(l) = to_lyrics(rec) {
                return Ok(l);
            }
        }

        // 2. Поиск: название без «Remastered», «feat.» и т.п., подбираем по длительности.
        let title = clean_title(&track.title);
        let found: Vec<LrclibRecord> = self
            .http
            .get(format!("{LRCLIB}/search"))
            .query(&[
                ("track_name", title.as_str()),
                ("artist_name", artist.as_str()),
            ])
            .timeout(Duration::from_secs(8))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(pick_best(found, duration_s).unwrap_or(Lyrics::NotFound))
    }
}

fn to_lyrics(rec: LrclibRecord) -> Option<Lyrics> {
    if rec.instrumental {
        return Some(Lyrics::Instrumental);
    }
    if let Some(synced) = rec.synced_lyrics.filter(|s| !s.trim().is_empty()) {
        let lines = lrc::parse(&synced);
        if !lines.is_empty() {
            return Some(Lyrics::Synced { lines });
        }
    }
    rec.plain_lyrics
        .filter(|s| !s.trim().is_empty())
        .map(|p| Lyrics::Plain {
            lines: p.lines().map(|l| l.trim().to_string()).collect(),
        })
}

/// Из результатов поиска берём подходящий по длительности, текст с таймкодами — в приоритете.
fn pick_best(records: Vec<LrclibRecord>, duration_s: f64) -> Option<Lyrics> {
    let mut close: Vec<LrclibRecord> = records
        .into_iter()
        .filter(|r| (r.duration - duration_s).abs() <= DURATION_TOLERANCE_S)
        .collect();
    close.sort_by_key(|r| {
        if r.synced_lyrics.as_deref().is_some_and(|s| !s.is_empty()) {
            0
        } else {
            1
        }
    });
    close.into_iter().find_map(to_lyrics)
}

/// «Песня - Remastered 2011» → «Песня», «Песня (feat. X)» → «Песня».
pub fn clean_title(title: &str) -> String {
    let mut t = title.to_string();
    if let Some(idx) = t.find(" - ") {
        t.truncate(idx);
    }
    let lower = t.to_lowercase();
    for marker in [
        "(feat",
        "(ft.",
        "(with ",
        "(remaster",
        "[feat",
        "(live",
        "(radio edit",
    ] {
        if let Some(idx) = lower.find(marker) {
            t.truncate(idx);
            break;
        }
    }
    t.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(duration: f64, synced: Option<&str>, plain: Option<&str>) -> LrclibRecord {
        LrclibRecord {
            duration,
            instrumental: false,
            plain_lyrics: plain.map(String::from),
            synced_lyrics: synced.map(String::from),
        }
    }

    #[test]
    fn cleans_titles() {
        assert_eq!(clean_title("Песня - Remastered 2011"), "Песня");
        assert_eq!(clean_title("Song (feat. Someone)"), "Song");
        assert_eq!(clean_title("Ночь (Live)"), "Ночь");
        assert_eq!(clean_title("Обычное название"), "Обычное название");
    }

    #[test]
    fn prefers_synced_with_matching_duration() {
        let records = vec![
            rec(200.0, None, Some("только текст")),
            rec(300.0, Some("[00:01.00] чужая длина"), None),
            rec(201.5, Some("[00:01.00] нужная"), None),
        ];
        match pick_best(records, 200.0) {
            Some(Lyrics::Synced { lines }) => assert_eq!(lines[0].text, "нужная"),
            other => panic!("ожидался синхронный текст, получено {other:?}"),
        }
    }

    #[test]
    fn falls_back_to_plain() {
        let records = vec![rec(200.0, None, Some("раз\nдва"))];
        match pick_best(records, 199.0) {
            Some(Lyrics::Plain { lines }) => assert_eq!(lines, vec!["раз", "два"]),
            other => panic!("ожидался простой текст, получено {other:?}"),
        }
    }

    #[test]
    fn nothing_when_durations_differ() {
        assert!(pick_best(vec![rec(100.0, Some("[00:01.00] x"), None)], 200.0).is_none());
    }
}
