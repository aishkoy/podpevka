// Типы совпадают с тем, что отдаёт Rust-часть (src-tauri/src).

export interface TrackInfo {
  id: string;
  title: string;
  artists: string[];
  album: string;
  duration_ms: number;
  image_url: string | null;
}

export interface Playback {
  source: string;
  track: TrackInfo | null;
  progress_ms: number;
  is_playing: boolean;
  device: { name: string; kind: string } | null;
  sampled_at_ms: number;
}

export interface LyricLine {
  start_ms: number;
  text: string;
}

export type Lyrics =
  | { kind: "synced"; lines: LyricLine[] }
  | { kind: "plain"; lines: string[] }
  | { kind: "instrumental" }
  | { kind: "not_found" };

export interface LyricsEvent {
  track_id: string;
  lyrics: Lyrics;
  offset_ms: number;
}

export type LyricsKind = "synced" | "plain" | "instrumental" | "not_found";

export interface LibraryItem {
  track: TrackInfo;
  lyrics: LyricsKind | null;
}

export interface Status {
  source: string;
  authorized: boolean;
  client_id: string | null;
  redirect_uri: string;
}

export type PlayerCommand =
  | { type: "play" }
  | { type: "pause" }
  | { type: "next" }
  | { type: "previous" }
  | { type: "seek"; position_ms: number }
  | { type: "skip_to"; steps: number };

export type Backdrop = "shadow" | "outline" | "panel";

export interface Appearance {
  accent: string;
  backdrop: Backdrop;
  mini: boolean;
}
