import { describe, expect, it } from "vitest";
import { approxPlainIndex, formatTime, lineFill, lineIndexAt, positionAt } from "./karaoke";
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
