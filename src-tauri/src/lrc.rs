//! Разбор текстов в формате LRC: `[01:42.30] строка песни`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricLine {
    /// Время начала строки от начала трека, в миллисекундах.
    pub start_ms: u64,
    pub text: String,
}

/// Разбирает LRC-текст в строки, отсортированные по времени.
///
/// Поддерживает `[mm:ss]`, `[mm:ss.xx]`, `[mm:ss.xxx]`, несколько меток на одной
/// строке (`[00:10.00][01:20.00] припев`) и тег `[offset:+/-ms]`.
/// Метаданные (`[ar:...]`, `[ti:...]`) и строки без времени пропускаются.
pub fn parse(input: &str) -> Vec<LyricLine> {
    let mut offset_ms: i64 = 0;
    let mut lines = Vec::new();

    for raw in input.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else { break };
            let tag = &after_open[..close];
            if let Some(ms) = parse_timestamp(tag) {
                stamps.push(ms);
            } else if let Some(value) = tag.strip_prefix("offset:") {
                offset_ms = value.trim().parse().unwrap_or(0);
            }
            rest = &after_open[close + 1..];
        }

        let text = rest.trim().to_string();
        for ms in stamps {
            // В LRC положительный offset означает «показывать раньше».
            let start = (ms as i64 - offset_ms).max(0) as u64;
            lines.push(LyricLine { start_ms: start, text: text.clone() });
        }
    }

    lines.sort_by_key(|l| l.start_ms);
    lines
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    let (min, sec) = tag.split_once(':')?;
    let min: u64 = min.trim().parse().ok()?;
    let (whole, frac) = match sec.split_once('.') {
        Some((w, f)) => (w, f),
        None => (sec, ""),
    };
    let whole: u64 = whole.trim().parse().ok()?;
    if whole >= 60 {
        return None;
    }
    let frac_ms = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().ok()? * 100,
        2 => frac.parse::<u64>().ok()? * 10,
        _ => frac[..3].parse::<u64>().ok()?,
    };
    Some(min * 60_000 + whole * 1000 + frac_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_lines() {
        let lines = parse("[00:12.50] Первая строка\n[00:15.00]Вторая");
        assert_eq!(
            lines,
            vec![
                LyricLine { start_ms: 12_500, text: "Первая строка".into() },
                LyricLine { start_ms: 15_000, text: "Вторая".into() },
            ]
        );
    }

    #[test]
    fn supports_precision_variants() {
        let lines = parse("[01:02]a\n[01:02.3]b\n[01:02.345]c");
        let times: Vec<u64> = lines.iter().map(|l| l.start_ms).collect();
        assert_eq!(times, vec![62_000, 62_300, 62_345]);
    }

    #[test]
    fn expands_repeated_timestamps_and_sorts() {
        let lines = parse("[00:30.00][00:10.00] припев\n[00:20.00] куплет");
        let got: Vec<(u64, &str)> = lines.iter().map(|l| (l.start_ms, l.text.as_str())).collect();
        assert_eq!(got, vec![(10_000, "припев"), (20_000, "куплет"), (30_000, "припев")]);
    }

    #[test]
    fn skips_metadata_and_applies_offset() {
        let lines = parse("[ar:Исполнитель]\n[ti:Песня]\n[offset:500]\n[00:10.00] строка\nбез времени");
        assert_eq!(lines, vec![LyricLine { start_ms: 9_500, text: "строка".into() }]);
    }

    #[test]
    fn keeps_empty_lines_as_pauses() {
        let lines = parse("[00:05.00] раз\n[00:08.00]\n[00:12.00] два");
        assert_eq!(lines[1].text, "");
        assert_eq!(lines.len(), 3);
    }
}
