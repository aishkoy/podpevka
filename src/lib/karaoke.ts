import type { LyricLine, Playback } from "./types";

/** Сколько длится последняя строка, если после неё ничего нет. */
const LAST_LINE_MS = 6000;

/**
 * Текущая позиция в треке. Источник присылает позицию раз в несколько секунд,
 * а между ответами мы досчитываем её сами, чтобы текст шёл плавно.
 */
export function positionAt(pb: Playback | null, nowMs: number, offsetMs = 0): number {
  if (!pb) return 0;
  const elapsed = pb.is_playing ? Math.max(0, nowMs - pb.sampled_at_ms) : 0;
  const duration = pb.track?.duration_ms ?? Number.POSITIVE_INFINITY;
  return Math.max(0, Math.min(pb.progress_ms + elapsed, duration) + offsetMs);
}

/** Индекс строки, которая звучит в момент `ms`; -1 — до первой строки. */
export function lineIndexAt(lines: LyricLine[], ms: number): number {
  let lo = 0;
  let hi = lines.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].start_ms <= ms) {
      found = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return found;
}

/**
 * Насколько закрашена строка (0..1). Таймкоды в LRC — только на начало
 * строки, поэтому закрашиваем равномерно до начала следующей.
 */
export function lineFill(lines: LyricLine[], index: number, ms: number): number {
  if (index < 0 || index >= lines.length) return 0;
  const start = lines[index].start_ms;
  const end = index + 1 < lines.length ? lines[index + 1].start_ms : start + LAST_LINE_MS;
  // Строка поётся не до самого конца промежутка: заканчиваем закрашивать чуть раньше.
  const span = Math.max(1, (end - start) * 0.9);
  return Math.min(1, Math.max(0, (ms - start) / span));
}

/** Для текста без таймкодов: примерная строка по доле прошедшего времени. */
export function approxPlainIndex(count: number, ms: number, durationMs: number): number {
  if (count === 0 || durationMs <= 0) return 0;
  return Math.min(count - 1, Math.floor((ms / durationMs) * count));
}

export function formatTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${s.toString().padStart(2, "0")}`;
}

/** Больше этого расхождения — перемотка или новая песня: переходим сразу. */
const SNAP_MS = 1500;
/** Какую долю мелкого расхождения исправляем за один ответ источника. */
const BLEND = 0.3;

/**
 * Новый ответ источника. Мелкое расхождение с нашим счётом (сеть, задержка
 * телефона) поправляем постепенно, чтобы текст не дёргался; большое — сразу.
 */
export function reconcile(prev: Playback | null, next: Playback | null, nowMs: number): Playback | null {
  if (!next || !prev || !next.is_playing || !prev.is_playing) return next;
  if (prev.track?.id !== next.track?.id) return next;
  const predicted = positionAt(prev, nowMs);
  const measured = positionAt(next, nowMs);
  const diff = measured - predicted;
  if (Math.abs(diff) > SNAP_MS) return next;
  return { ...next, progress_ms: predicted + diff * BLEND, sampled_at_ms: nowMs };
}

export interface Token {
  text: string;
  /** Позиция первого символа в строке. */
  start: number;
  space: boolean;
}

/** Строка → слова и пробелы между ними, чтобы закрашивать каждое слово отдельно. */
export function tokenize(line: string): Token[] {
  const out: Token[] = [];
  let pos = 0;
  for (const part of line.split(/(\s+)/)) {
    if (!part) continue;
    out.push({ text: part, start: pos, space: /^\s+$/.test(part) });
    pos += part.length;
  }
  return out;
}

/** Насколько закрашено слово (0..1), если вся строка закрашена на `fill`. */
export function tokenFill(token: Token, fill: number, lineLength: number): number {
  if (lineLength === 0) return 0;
  const filledChars = fill * lineLength;
  return Math.min(1, Math.max(0, (filledChars - token.start) / token.text.length));
}

/** Длинные строки чуть мельче, чтобы реже переносились. */
export function currentFontSize(length: number): number {
  if (length <= 26) return 42;
  if (length <= 38) return 36;
  return 30;
}
