<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import {
    approxPlainIndex,
    currentFontSize,
    formatTime,
    lineFill,
    lineIndexAt,
    positionAt,
    reconcile,
    tokenFill,
    tokenize,
  } from "$lib/karaoke";
  import type { Appearance, LyricsEvent, Playback, PlayerCommand } from "$lib/types";

  let playback = $state<Playback | null>(null);
  let lyricsEvent = $state<LyricsEvent | null>(null);
  let offset = $state(0);
  let interactive = $state(false);
  let now = $state(Date.now());
  let error = $state("");
  let appearance = $state<Appearance>({ accent: "#B9A6FF", backdrop: "shadow", mini: false });

  const track = $derived(playback?.track ?? null);
  const lyrics = $derived(lyricsEvent && track && lyricsEvent.track_id === track.id ? lyricsEvent.lyrics : null);
  const position = $derived(positionAt(playback, now));
  const lyricPos = $derived(position + offset);
  const duration = $derived(track?.duration_ms ?? 0);

  // Три строки на экране: предыдущая, текущая (закрашивается), следующая.
  const view = $derived.by(() => {
    if (!track) return { key: "none", prev: "", current: "Ничего не играет", next: "", fill: 0, karaoke: false };
    if (!lyrics) return { key: "loading", prev: "", current: track.title, next: "Загружаю текст…", fill: 0, karaoke: false };
    switch (lyrics.kind) {
      case "synced": {
        const ls = lyrics.lines;
        const i = lineIndexAt(ls, lyricPos);
        const text = (k: number) => (k >= 0 && k < ls.length ? ls[k].text || "• • •" : "");
        return {
          key: `${track.id}:${i}`,
          prev: text(i - 1),
          current: i < 0 ? "• • •" : text(i),
          next: text(i + 1),
          fill: i < 0 ? 0 : lineFill(ls, i, lyricPos),
          karaoke: i >= 0,
        };
      }
      case "plain": {
        const ls = lyrics.lines.filter((l) => l !== "");
        const i = approxPlainIndex(ls.length, position, duration);
        return { key: `${track.id}:${i}`, prev: ls[i - 1] ?? "", current: ls[i] ?? "", next: ls[i + 1] ?? "", fill: 0, karaoke: false };
      }
      case "instrumental":
        return { key: "instrumental", prev: "", current: "Инструментал", next: track.title, fill: 0, karaoke: false };
      default:
        return { key: "missing", prev: track.title, current: "Текст не найден", next: track.artists.join(", "), fill: 0, karaoke: false };
    }
  });

  // Слова текущей строки пересчитываются только при смене строки, не каждый кадр.
  const tokens = $derived(tokenize(view.current));
  const fontSize = $derived(currentFontSize(view.current.length));

  async function control(command: PlayerCommand) {
    error = "";
    try {
      await invoke("player_control", { command });
    } catch (e) {
      error = String(e);
    }
  }

  function seek(e: MouseEvent) {
    if (!duration) return;
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const share = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    control({ type: "seek", position_ms: Math.round(share * duration) });
  }

  async function shiftOffset(delta: number) {
    if (!track) return;
    offset += delta;
    await invoke("set_offset", { trackId: track.id, offsetMs: offset });
  }

  onMount(() => {
    let frame = 0;
    const tick = () => {
      now = Date.now();
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);

    const unlisten = Promise.all([
      listen<Playback | null>("playback", (e) => (playback = reconcile(playback, e.payload, Date.now()))),
      listen<LyricsEvent>("lyrics", (e) => {
        lyricsEvent = e.payload;
        offset = e.payload.offset_ms;
      }),
      listen<boolean>("overlay-interactive", (e) => (interactive = e.payload)),
      listen<Appearance>("appearance", (e) => (appearance = e.payload)),
    ]);

    invoke<Appearance>("get_appearance").then((a) => (appearance = a)).catch(() => {});

    // Окно могло открыться посреди песни: берём то, что уже известно.
    invoke<Playback | null>("current_playback")
      .then(async (pb) => {
        playback = pb;
        if (pb?.track) {
          const ev = await invoke<LyricsEvent>("lyrics_for", { track: pb.track });
          lyricsEvent = ev;
          offset = ev.offset_ms;
        }
      })
      .catch((e) => (error = String(e)));

    return () => {
      cancelAnimationFrame(frame);
      unlisten.then((fns) => fns.forEach((f) => f()));
    };
  });
</script>

<div
  class="overlay backdrop-{appearance.backdrop}"
  class:interactive
  class:mini={appearance.mini}
  style:--accent={appearance.accent}
>
  {#if interactive}
    <div class="topbar" data-tauri-drag-region>
      <span class="pill">
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="7" y="2" width="10" height="20" rx="2"></rect><path d="M11 18h2"></path></svg>
        {playback?.device?.name ?? "Нет устройства"} · Spotify
        <span class="dot" class:off={!playback?.is_playing}></span>
      </span>
      <div class="tools">
        <button class="small" onclick={() => shiftOffset(-500)} aria-label="Текст на 0,5 с раньше">−0,5 с</button>
        <span class="offset">{offset === 0 ? "сдвиг 0" : `${offset > 0 ? "+" : "−"}${Math.abs(offset / 1000)} с`}</span>
        <button class="small" onclick={() => shiftOffset(500)} aria-label="Текст на 0,5 с позже">+0,5 с</button>
        <button
          class="small"
          onclick={() => invoke("set_appearance", { appearance: { ...appearance, mini: !appearance.mini } })}
          aria-pressed={appearance.mini}>{appearance.mini ? "Обычный" : "Мини"}</button
        >
        <button class="icon" onclick={() => invoke("open_menu")} aria-label="Открыть меню">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M3 6h18M3 12h18M3 18h12"></path></svg>
        </button>
        <button class="icon" onclick={() => invoke("set_interactive", { interactive: false })} aria-label="Закрепить: клики проходят сквозь окно">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="5" y="11" width="14" height="10" rx="2"></rect><path d="M8 11V7a4 4 0 0 1 8 0v4"></path></svg>
        </button>
        <button class="icon" onclick={() => invoke("hide_overlay")} aria-label="Скрыть текст">
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"></path></svg>
        </button>
      </div>
    </div>
  {/if}

  <div class="content">
  <div class="lyrics">
    <!-- При смене строки блок плавно уезжает вверх: прошлая строка уменьшается,
         новая вырастает из маленькой, следующая проявляется. -->
    {#key view.key}
      <div class="stack">
        {#if !appearance.mini}<p class="line side prev">{view.prev}</p>{/if}
        <p class="line current" style:font-size={`${appearance.mini ? Math.min(fontSize, 28) : fontSize}px`}>
          {#if view.karaoke}
            {#each tokens as token, k (k)}
              {#if token.space}{token.text}{:else}<span
                  class="word"
                  style:--fill={`${(tokenFill(token, view.fill, view.current.length) * 100).toFixed(1)}%`}
                  >{token.text}</span
                >{/if}
            {/each}
          {:else}
            {view.current}
          {/if}
        </p>
        {#if !appearance.mini}<p class="line side next">{view.next}</p>{/if}
      </div>
    {/key}
  </div>

  {#if interactive}
    <div class="controls">
      <button class="icon" onclick={() => control({ type: "previous" })} aria-label="Предыдущий трек">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M19 20L9 12l10-8v16zM5 19V5"></path></svg>
      </button>
      <button class="icon play" onclick={() => control({ type: playback?.is_playing ? "pause" : "play" })} aria-label={playback?.is_playing ? "Пауза" : "Играть"}>
        {#if playback?.is_playing}
          <svg width="22" height="22" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="6" y="5" width="4" height="14" rx="1"></rect><rect x="14" y="5" width="4" height="14" rx="1"></rect></svg>
        {:else}
          <svg width="22" height="22" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7 4l13 8-13 8z"></path></svg>
        {/if}
      </button>
      <button class="icon" onclick={() => control({ type: "next" })} aria-label="Следующий трек">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M5 4l10 8-10 8V4zM19 5v14"></path></svg>
      </button>
    </div>
  {/if}

  {#if track}
    <div class="progress">
      {#if !appearance.mini}<span class="time">{formatTime(position)}</span>{/if}
      <button class="bar" class:thick={interactive} onclick={seek} disabled={!interactive} aria-label="Перемотать">
        <span class="fill" style:width={`${duration ? (position / duration) * 100 : 0}%`}></span>
      </button>
      {#if !appearance.mini}<span class="time">{formatTime(duration)}</span>{/if}
    </div>
  {/if}
  </div>

  {#if error && interactive}
    <p class="error">{error}</p>
  {/if}

  {#if interactive}
    <button class="resize" onmousedown={() => getCurrentWindow().startResizeDragging("SouthEast")} aria-label="Изменить размер окна"></button>
  {/if}
</div>

<style>
  :global(html), :global(body) {
    background: transparent !important;
    overflow: hidden;
    user-select: none;
  }
  .overlay {
    position: fixed;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    padding: 56px 24px 22px;
    border: 1px dashed transparent;
    border-radius: 16px;
  }
  .overlay.interactive {
    border-color: rgba(255, 255, 255, 0.35);
    background: rgba(12, 12, 20, 0.18);
  }
  .lyrics {
    width: 100%;
    text-align: center;
  }
  .stack {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 10px;
    animation: rise 420ms cubic-bezier(0.2, 0.7, 0.2, 1);
  }
  .line {
    margin: 0;
    max-width: 100%;
    text-shadow: 0 2px 12px rgba(0, 0, 0, 0.85), 0 0 2px rgba(0, 0, 0, 0.9);
  }
  .side {
    min-height: 1.3em;
    font-size: 22px;
    font-weight: 500;
    color: rgba(255, 255, 255, 0.55);
  }
  .current {
    font-weight: 700;
    letter-spacing: -0.3px;
    line-height: 1.2;
    color: #fff;
    animation: grow 420ms cubic-bezier(0.2, 0.7, 0.2, 1);
    /* У слов с background-clip text-shadow ложится поверх букв — тень даёт filter. */
    filter: drop-shadow(0 2px 6px rgba(0, 0, 0, 0.9));
  }
  .current:has(.word) {
    text-shadow: none;
  }
  /* Караоке по словам: так закрашивание идёт по тексту, как его читают,
     даже если строка перенеслась на две. */
  .word {
    display: inline-block;
    color: transparent;
    background: linear-gradient(90deg, var(--accent) var(--fill), rgba(255, 255, 255, 0.6) var(--fill));
    -webkit-background-clip: text;
    background-clip: text;
  }
  .prev {
    animation: shrink 420ms cubic-bezier(0.2, 0.7, 0.2, 1);
  }
  .next {
    animation: fade-in 420ms ease-out;
  }
  @keyframes rise {
    from { transform: translateY(34px); }
    to { transform: none; }
  }
  @keyframes grow {
    from { transform: scale(0.6); opacity: 0.6; }
    to { transform: none; opacity: 1; }
  }
  @keyframes shrink {
    from { transform: scale(1.6); color: rgba(255, 255, 255, 0.9); }
    to { transform: none; }
  }
  @keyframes fade-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }
  /* ---- Чем отделить текст от фона ---- */
  /* Обводка: четыре тени без размытия вокруг букв. Через filter, потому что
     закрашенные слова (background-clip: text) обычная text-shadow перекрывает. */
  .backdrop-outline .lyrics,
  .backdrop-outline .progress {
    filter: drop-shadow(1.5px 0 0 rgba(0, 0, 0, 0.9)) drop-shadow(-1.5px 0 0 rgba(0, 0, 0, 0.9))
      drop-shadow(0 1.5px 0 rgba(0, 0, 0, 0.9)) drop-shadow(0 -1.5px 0 rgba(0, 0, 0, 0.9));
  }
  .backdrop-outline .side {
    color: rgba(255, 255, 255, 0.85);
  }
  .backdrop-outline .word {
    background-image: linear-gradient(90deg, var(--accent) var(--fill), #fff var(--fill));
  }
  /* Подложка: полупрозрачная тёмная плашка под текстом. */
  .content {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    width: 100%;
  }
  .backdrop-panel .content,
  .mini .content {
    width: auto;
    max-width: 100%;
    padding: 12px 28px 14px;
    border-radius: 20px;
    background: rgba(12, 12, 20, 0.62);
    backdrop-filter: blur(10px);
  }
  .backdrop-panel .side {
    color: rgba(255, 255, 255, 0.7);
  }

  /* ---- Мини-режим: только текущая строка ---- */
  .mini .content {
    gap: 6px;
    padding: 8px 26px 10px;
    border-radius: 28px;
  }
  .mini.backdrop-shadow .content {
    background: rgba(12, 12, 20, 0.55);
  }
  .mini .stack {
    gap: 0;
  }
  .mini .progress {
    margin-top: 0;
  }
  .mini .bar:not(.thick) {
    width: 240px;
    height: 2px;
  }

  .progress {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-top: 6px;
  }
  .time {
    font-size: 12px;
    color: rgba(255, 255, 255, 0.8);
    font-variant-numeric: tabular-nums;
    text-shadow: 0 1px 6px rgba(0, 0, 0, 0.9);
  }
  .bar {
    position: relative;
    width: 420px;
    height: 3px;
    padding: 0;
    border: 0;
    border-radius: 2px;
    background: rgba(255, 255, 255, 0.25);
    box-shadow: 0 1px 6px rgba(0, 0, 0, 0.6);
    overflow: hidden;
  }
  .bar.thick {
    height: 6px;
    cursor: pointer;
  }
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    background: var(--accent);
  }
  .topbar {
    position: absolute;
    top: 10px;
    left: 12px;
    right: 12px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    cursor: grab;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-radius: 999px;
    background: rgba(20, 20, 30, 0.7);
    font-size: 13px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
  }
  .dot.off {
    background: var(--muted);
  }
  .tools, .controls {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .controls {
    gap: 16px;
  }
  .icon, .small {
    border: 0;
    color: #fff;
    background: rgba(20, 20, 30, 0.7);
    cursor: pointer;
  }
  .icon {
    width: 44px;
    height: 44px;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .icon.play {
    width: 56px;
    height: 56px;
    background: var(--accent);
    color: var(--accent-ink);
  }
  .small {
    height: 32px;
    padding: 0 10px;
    border-radius: 999px;
    font-size: 12px;
  }
  .offset {
    min-width: 64px;
    text-align: center;
    font-size: 12px;
    color: #fff;
    text-shadow: 0 1px 6px rgba(0, 0, 0, 0.9);
  }
  .error {
    margin: 0;
    padding: 4px 12px;
    border-radius: 8px;
    background: rgba(60, 20, 30, 0.85);
    font-size: 13px;
  }
  .resize {
    position: absolute;
    right: 4px;
    bottom: 4px;
    width: 18px;
    height: 18px;
    padding: 0;
    border: 0;
    border-right: 3px solid rgba(255, 255, 255, 0.5);
    border-bottom: 3px solid rgba(255, 255, 255, 0.5);
    border-radius: 0 0 6px 0;
    background: transparent;
    cursor: nwse-resize;
  }
</style>
