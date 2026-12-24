//! Кэш списков «очередь» и «недавно прослушанное».
//!
//! Spotify строго ограничивает число запросов, а за превышение может закрыть
//! доступ на часы. Поэтому списки запрашиваются только когда они могли
//! измениться: сменился трек, вышел срок годности или пользователь нажал
//! «Обновить». Ответ 429 запоминается, и до его окончания Spotify больше не
//! трогаем — показываем то, что уже есть.

use std::future::Future;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::source::{SourceError, TrackInfo};

/// Даже по кнопке «Обновить» не чаще, чем раз в столько.
const MIN_GAP: Duration = Duration::from_secs(5);

struct Entry {
    tracks: Vec<TrackInfo>,
    /// Какой трек играл, когда список получен.
    for_track: Option<String>,
    at: Instant,
}

#[derive(Default)]
struct Slot {
    entry: Option<Entry>,
    last_attempt: Option<Instant>,
    blocked_until: Option<Instant>,
    last_error: Option<String>,
}

impl Slot {
    fn should_fetch(&self, now: Instant, track: Option<&str>, ttl: Duration, force: bool) -> bool {
        if self.blocked_until.is_some_and(|until| now < until) {
            return false;
        }
        if self
            .last_attempt
            .is_some_and(|t| now.duration_since(t) < MIN_GAP)
        {
            return false;
        }
        match &self.entry {
            None => true,
            Some(e) => force || e.for_track.as_deref() != track || now.duration_since(e.at) >= ttl,
        }
    }

    fn error_now(&self, now: Instant) -> Option<String> {
        match self.blocked_until {
            Some(until) if now < until => Some(format!(
                "Spotify временно ограничил запросы, попробую снова через {}",
                human_wait(until - now)
            )),
            _ => self.last_error.clone(),
        }
    }
}

pub struct ListCache {
    ttl: Duration,
    slot: Mutex<Slot>,
}

impl ListCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slot: Mutex::new(Slot::default()),
        }
    }

    /// То, что уже загружено, без обращения к Spotify.
    pub async fn cached(&self) -> Vec<TrackInfo> {
        let slot = self.slot.lock().await;
        slot.entry.as_ref().map(|e| e.tracks.clone()).unwrap_or_default()
    }

    /// Список из кэша или, если пора, свежий. Ошибка идёт рядом со списком:
    /// старые данные лучше пустоты.
    pub async fn get<F, Fut>(
        &self,
        track: Option<&str>,
        force: bool,
        fetch: F,
    ) -> (Vec<TrackInfo>, Option<String>)
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<TrackInfo>, SourceError>>,
    {
        // Замок держим и во время запроса: два одновременных вызова дадут один запрос.
        let mut slot = self.slot.lock().await;
        let now = Instant::now();
        if slot.should_fetch(now, track, self.ttl, force) {
            slot.last_attempt = Some(now);
            match fetch().await {
                Ok(tracks) => {
                    slot.entry = Some(Entry {
                        tracks,
                        for_track: track.map(str::to_owned),
                        at: Instant::now(),
                    });
                    slot.last_error = None;
                    slot.blocked_until = None;
                }
                Err(SourceError::RateLimited(secs)) => {
                    crate::applog::log!("spotify: лимит запросов, пауза {secs} с");
                    slot.blocked_until = Some(Instant::now() + Duration::from_secs(secs.max(1)));
                }
                Err(e) => slot.last_error = Some(e.to_string()),
            }
        }
        let tracks = slot
            .entry
            .as_ref()
            .map(|e| e.tracks.clone())
            .unwrap_or_default();
        (tracks, slot.error_now(Instant::now()))
    }
}

/// «18 ч 23 мин», «4 мин», «30 с».
pub fn human_wait(d: Duration) -> String {
    // Округляем вверх: «через 59 мин» вместо честного часа выглядит странно.
    let secs = (d.as_secs() + u64::from(d.subsec_nanos() > 0)).max(1);
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, 0) => format!("{secs} с"),
        (0, m) => format!("{m} мин"),
        (h, 0) => format!("{h} ч"),
        (h, m) => format!("{h} ч {m} мин"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> TrackInfo {
        TrackInfo {
            id: id.into(),
            title: id.into(),
            artists: vec![],
            album: String::new(),
            duration_ms: 0,
            image_url: None,
        }
    }

    #[test]
    fn human_wait_formats() {
        assert_eq!(human_wait(Duration::from_secs(66172)), "18 ч 22 мин");
        assert_eq!(human_wait(Duration::from_secs(7200)), "2 ч");
        assert_eq!(human_wait(Duration::from_secs(240)), "4 мин");
        assert_eq!(human_wait(Duration::from_secs(30)), "30 с");
    }

    #[tokio::test]
    async fn fetches_only_when_track_changes() {
        let cache = ListCache::new(Duration::from_secs(600));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![track("x")])
        };
        cache.get(Some("a"), false, fetch).await;
        cache.get(Some("a"), false, fetch).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Новый трек, но прошло меньше MIN_GAP — всё равно из кэша.
        let (tracks, err) = cache.get(Some("b"), false, fetch).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(tracks.len(), 1);
        assert!(err.is_none());
    }

    #[test]
    fn decision_rules() {
        let now = Instant::now();
        let ttl = Duration::from_secs(600);
        let long_ago = now - Duration::from_secs(60);
        let mut slot = Slot {
            entry: Some(Entry {
                tracks: vec![],
                for_track: Some("a".into()),
                at: long_ago,
            }),
            last_attempt: Some(long_ago),
            ..Default::default()
        };
        assert!(
            !slot.should_fetch(now, Some("a"), ttl, false),
            "тот же трек, срок не вышел"
        );
        assert!(
            slot.should_fetch(now, Some("b"), ttl, false),
            "сменился трек"
        );
        assert!(
            slot.should_fetch(now, Some("a"), ttl, true),
            "кнопка «Обновить»"
        );
        assert!(
            slot.should_fetch(now, Some("a"), Duration::from_secs(30), false),
            "срок вышел"
        );

        slot.blocked_until = Some(now + Duration::from_secs(66172));
        assert!(
            !slot.should_fetch(now, Some("b"), ttl, true),
            "во время блокировки — никогда"
        );
        assert!(slot.error_now(now).unwrap().contains("18 ч 22 мин"));
    }

    #[tokio::test]
    async fn rate_limit_keeps_old_list() {
        let cache = ListCache::new(Duration::from_secs(600));
        cache
            .get(Some("a"), false, || async { Ok(vec![track("x")]) })
            .await;
        cache.slot.lock().await.last_attempt = None;
        let (tracks, err) = cache
            .get(Some("b"), false, || async {
                Err(SourceError::RateLimited(3600))
            })
            .await;
        assert_eq!(tracks.len(), 1, "старый список остался");
        assert!(err.unwrap().contains("1 ч"));
    }
}
