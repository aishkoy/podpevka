import { describe, expect, it } from "vitest";
import {
  approxPlainIndex,
  formatTime,
  lineFill,
  lineIndexAt,
  positionAt,
  reconcile,
  tokenFill,
  tokenize,
} from "./karaoke";
import type { Playback } from "./types";

const lines = [
  { start_ms: 1000, text: "раз" },
  { start_ms: 5000, text: "два" },
  { start_ms: 9000, text: "три" },
];

const pb = (over: Partial<Playback> = {}): Playback => ({
  source: "spotify",
  track: { id: "t", title: "", artists: [], album: "", duration_ms: 200_000, image_url: null },
  progress_ms: 10_000,
  is_playing: true,
  device: null,
  sampled_at_ms: 1_000_000,
  ...over,
});

describe("positionAt", () => {
  it("досчитывает время, пока играет", () => {
    expect(positionAt(pb(), 1_000_750)).toBe(10_750);
  });
  it("стоит на месте на паузе", () => {
    expect(positionAt(pb({ is_playing: false }), 1_005_000)).toBe(10_000);
  });
  it("не уходит за длину трека и учитывает сдвиг", () => {
    expect(positionAt(pb({ progress_ms: 199_900 }), 1_010_000)).toBe(200_000);
    expect(positionAt(pb(), 1_000_000, -500)).toBe(9_500);
  });
});

describe("lineIndexAt", () => {
  it("находит текущую строку", () => {
    expect(lineIndexAt(lines, 0)).toBe(-1);
    expect(lineIndexAt(lines, 1000)).toBe(0);
    expect(lineIndexAt(lines, 7000)).toBe(1);
    expect(lineIndexAt(lines, 60_000)).toBe(2);
  });
});

describe("lineFill", () => {
  it("закрашивает строку к началу следующей", () => {
    expect(lineFill(lines, 0, 1000)).toBe(0);
    expect(lineFill(lines, 0, 1000 + 1800)).toBeCloseTo(0.5);
    expect(lineFill(lines, 0, 4900)).toBe(1);
  });
});

describe("разное", () => {
  it("примерная строка для текста без таймкодов", () => {
    expect(approxPlainIndex(10, 100_000, 200_000)).toBe(5);
    expect(approxPlainIndex(10, 200_000, 200_000)).toBe(9);
  });
  it("форматирует время", () => {
    expect(formatTime(102_400)).toBe("1:42");
    expect(formatTime(5_000)).toBe("0:05");
  });
});

describe("reconcile", () => {
  it("мелкое расхождение исправляет постепенно", () => {
    const prev = pb({ progress_ms: 10_000, sampled_at_ms: 1_000_000 });
    const next = pb({ progress_ms: 11_400, sampled_at_ms: 1_001_000 }); // +400 мс к нашему счёту
    const r = reconcile(prev, next, 1_001_000)!;
    expect(positionAt(r, 1_001_000)).toBeCloseTo(11_000 + 400 * 0.3);
  });
  it("перемотку и новую песню применяет сразу", () => {
    const prev = pb({ progress_ms: 10_000, sampled_at_ms: 1_000_000 });
    const seek = pb({ progress_ms: 60_000, sampled_at_ms: 1_001_000 });
    expect(reconcile(prev, seek, 1_001_000)).toBe(seek);
    const other = pb({ track: { ...prev.track!, id: "другая" }, sampled_at_ms: 1_001_000 });
    expect(reconcile(prev, other, 1_001_000)).toBe(other);
  });
});

describe("слова", () => {
  it("делит строку на слова и пробелы", () => {
    const t = tokenize("Ловить воздух  губами");
    expect(t.map((x) => x.text)).toEqual(["Ловить", " ", "воздух", "  ", "губами"]);
    expect(t[2].start).toBe(7);
  });
  it("закрашивает слова по порядку, через перенос строки", () => {
    const line = "раз два";
    const [first, , second] = tokenize(line);
    expect(tokenFill(first, 0.5, line.length)).toBe(1);
    expect(tokenFill(second, 0.5, line.length)).toBe(0);
    expect(tokenFill(second, 1, line.length)).toBe(1);
  });
});
