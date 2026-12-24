<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { formatTime, positionAt } from "$lib/karaoke";
  import type { Appearance, Backdrop, LibraryItem, LyricsKind, Playback, Status } from "$lib/types";
  import { findUpdate, installUpdate, type UpdateState } from "$lib/updates";

  let status = $state<Status | null>(null);
  let playback = $state<Playback | null>(null);
  let queue = $state<LibraryItem[]>([]);
  let recent = $state<LibraryItem[]>([]);
  let queueError = $state("");
  let recentError = $state("");
  let appearance = $state<Appearance | null>(null);
  let updateState = $state<UpdateState>({ kind: "none" });
  let syncError = $state<string | null>(null);

  async function checkUpdates() {
    if (updateState.kind === "downloading") return;
    updateState = await findUpdate();
  }

  async function applyUpdate() {
    if (updateState.kind !== "available") return;
    const { update, version } = updateState;
    updateState = { kind: "downloading", version, percent: null };
    try {
      await installUpdate(update, (percent) => (updateState = { kind: "downloading", version, percent }));
    } catch (e) {
      updateState = { kind: "error", message: String(e) };
    }
  }

  const swatches = [
    { name: "Лаванда", color: "#B9A6FF" },
    { name: "Мята", color: "#7CF2C4" },
    { name: "Солнце", color: "#FFD166" },
    { name: "Розовый", color: "#FF8FA3" },
    { name: "Голубой", color: "#9DB4FF" },
  ];
  const backdrops: { value: Backdrop; label: string }[] = [
    { value: "shadow", label: "Тень" },
    { value: "outline", label: "Обводка" },
    { value: "panel", label: "Подложка" },
  ];

  async function updateAppearance(patch: Partial<Appearance>) {
    if (!appearance) return;
    try {
      appearance = await invoke<Appearance>("set_appearance", { appearance: { ...appearance, ...patch } });
    } catch (e) {
      error = String(e);
    }
  }

  // Цвет меню тоже следует выбранному акценту.
  $effect(() => {
    if (appearance) document.documentElement.style.setProperty("--accent", appearance.accent);
  });
  let clientId = $state("");
  let busy = $state(false);
  let error = $state("");
  let now = $state(Date.now());

  const track = $derived(playback?.track ?? null);
  const position = $derived(positionAt(playback, now));

  const badges: Record<LyricsKind, { label: string; cls: string }> = {
    synced: { label: "караоке", cls: "synced" },
    plain: { label: "только текст", cls: "plain" },
    instrumental: { label: "инструментал", cls: "none" },
    not_found: { label: "нет текста", cls: "none" },
  };

  async function refreshStatus(attempt = 0): Promise<void> {
    try {
      status = await invoke<Status>("get_status");
      clientId = status.client_id ?? "";
      if (error.startsWith("Не удалось связаться")) error = "";
    } catch (e) {
      if (attempt < 20) {
        await new Promise((r) => setTimeout(r, 300));
        return refreshStatus(attempt + 1);
      }
      error = `Не удалось связаться с приложением: ${e}`;
    }
  }

  /**
   * Списки берутся из кэша в приложении: в Spotify оно сходит, только если
   * сменился трек или нажата «Обновить» (force) — иначе Spotify блокирует
   * за слишком частые запросы.
   */
  async function refreshLibrary(force = false) {
    if (!status?.authorized) return;
    try {
      const lib = await invoke<{
        queue: LibraryItem[];
        recent: LibraryItem[];
        queue_error: string | null;
        recent_error: string | null;
      }>("library", { force });
      queue = lib.queue;
      recent = lib.recent;
      queueError = lib.queue_error ?? "";
      recentError = lib.recent_error ?? "";
    } catch (e) {
      error = String(e);
    }
  }

  async function run(action: () => Promise<unknown>) {
    busy = true;
    error = "";
    try {
      await action();
      await refreshStatus();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  const saveClientId = () => run(() => invoke("set_client_id", { clientId }));
  const login = () => run(() => invoke("spotify_login"));
  const logout = () => run(() => invoke("spotify_logout"));
  const showOverlay = () => run(() => invoke("show_overlay"));

  /** Включить трек из очереди: index — его место в списке, с нуля. */
  async function playFromQueue(index: number) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      await invoke("play_from_queue", { track: queue[index].track });
      // Играть будет выбранный трек и всё, что за ним, — покажем это сразу.
      // Свежий список придёт сам, когда Spotify сообщит о смене трека.
      queue = queue.slice(index + 1);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    refreshStatus().then(() => refreshLibrary());
    checkUpdates();
    invoke<string | null>("get_sync_error").then((e) => (syncError = e)).catch(() => {});
    // Приложение может висеть открытым днями — заглядываем раз в 6 часов.
    const updateTimer = setInterval(checkUpdates, 6 * 60 * 60 * 1000);
    invoke<Appearance>("get_appearance").then((a) => (appearance = a)).catch(() => {});
    let lastTrack: string | undefined;
    invoke<Playback | null>("current_playback")
      .then((pb) => {
        playback = pb;
        lastTrack = pb?.track?.id;
      })
      .catch(() => {});
    const unlisten = Promise.all([
      listen<string | null>("sync_error", (e) => (syncError = e.payload)),
      listen<Playback | null>("playback", (e) => {
        playback = e.payload;
        const id = e.payload?.track?.id;
        if (id !== lastTrack) {
          lastTrack = id;
          // Сменился трек — единственный повод снова спросить Spotify про списки.
          // Чуть ждём: Spotify не сразу добавляет песню в историю, а тексты
          // следующих песен как раз успеют подгрузиться.
          setTimeout(() => refreshLibrary(), 2500);
        }
      }),
      listen<boolean>("auth", () => refreshStatus().then(() => refreshLibrary())),
      listen<Appearance>("appearance", (e) => (appearance = e.payload)),
    ]);
    const timer = setInterval(() => (now = Date.now()), 500);
    return () => {
      clearInterval(timer);
      clearInterval(updateTimer);
      unlisten.then((fns) => fns.forEach((f) => f()));
    };
  });
</script>

{#snippet rowContent(item: LibraryItem, n: number)}
  <span class="num">{n}</span>
  <div class="meta">
    <span class="title">{item.track.title}</span>
    <span class="sub">{item.track.artists.join(", ")}</span>
  </div>
  {#if item.lyrics}
    <span class="badge {badges[item.lyrics].cls}">{badges[item.lyrics].label}</span>
  {:else}
    <span class="badge none">ещё не загружен</span>
  {/if}
{/snippet}

{#snippet trackRow(item: LibraryItem, n: number)}
  <li class="row">{@render rowContent(item, n)}</li>
{/snippet}

{#snippet queueRow(item: LibraryItem, index: number)}
  <li>
    <button
      class="row playable"
      onclick={() => playFromQueue(index)}
      disabled={busy}
      title="Включить этот трек"
      aria-label={`Включить «${item.track.title}»`}
    >
      {@render rowContent(item, index + 1)}
      <svg class="play-icon" width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M8 5v14l11-7z"></path></svg>
    </button>
  </li>
{/snippet}

<div class="app">
  <nav class="side" aria-label="Источники">
    <div class="brand">Подпевка</div>

    <div class="group">
      <div class="label">Источник</div>
      <div class="source active">
        <span class="dot" class:on={status?.authorized}></span>
        <span class="grow">Spotify</span>
        <span class="state">{status?.authorized ? "подключено" : "не подключено"}</span>
      </div>
      <div class="source" aria-disabled="true">
        <span class="dot ring"></span>
        <span class="grow">Яндекс Музыка</span>
        <span class="state">скоро</span>
      </div>
    </div>

    {#if status?.authorized}
      <div class="group">
        <div class="label">Играет на устройстве</div>
        <div class="device">
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" stroke-width="2" aria-hidden="true"><rect x="7" y="2" width="10" height="20" rx="2"></rect><path d="M11 18h2"></path></svg>
          <div class="meta">
            <span>{playback?.device?.name ?? "Ничего не играет"}</span>
            <span class="sub">{playback?.device ? "синхронизировано" : "включи музыку на телефоне"}</span>
          </div>
        </div>
      </div>
    {/if}

    {#if appearance}
      <div class="group">
        <div class="label">Текст на экране</div>
        <div class="swatches" role="radiogroup" aria-label="Цвет текста">
          {#each swatches as sw (sw.color)}
            <button
              class="swatch"
              class:picked={appearance.accent.toLowerCase() === sw.color.toLowerCase()}
              style:background={sw.color}
              role="radio"
              aria-checked={appearance.accent.toLowerCase() === sw.color.toLowerCase()}
              aria-label={sw.name}
              title={sw.name}
              onclick={() => updateAppearance({ accent: sw.color })}
            ></button>
          {/each}
          <label class="swatch custom" title="Свой цвет">
            <span class="visually-hidden">Свой цвет</span>
            <input type="color" value={appearance.accent} onchange={(e) => updateAppearance({ accent: e.currentTarget.value })} />
          </label>
        </div>
        <div class="segmented" role="radiogroup" aria-label="Фон под текстом">
          {#each backdrops as b (b.value)}
            <button
              role="radio"
              aria-checked={appearance.backdrop === b.value}
              class:on={appearance.backdrop === b.value}
              onclick={() => updateAppearance({ backdrop: b.value })}>{b.label}</button
            >
          {/each}
        </div>
        <label class="check">
          <input type="checkbox" checked={appearance.mini} onchange={(e) => updateAppearance({ mini: e.currentTarget.checked })} />
          Мини-режим: одна строка
        </label>
      </div>
    {/if}

    <div class="foot">
      <span class="sub">Ctrl+Shift+L — кнопки на тексте</span>
      <span class="sub">Ctrl+Shift+H — показать/скрыть текст</span>
      <span class="sub">Ctrl+Shift+M — мини-режим</span>
      {#if status?.authorized}
        <button class="link" onclick={logout} disabled={busy}>Выйти из Spotify</button>
      {/if}
    </div>
  </nav>

  <main class="main">
    {#if updateState.kind === "available"}
      <div class="update" role="status">
        <span>Вышла новая версия <b>{updateState.version}</b></span>
        <button class="primary" onclick={applyUpdate}>Обновить</button>
      </div>
    {:else if updateState.kind === "downloading"}
      <div class="update" role="status">
        <span>Скачиваю версию {updateState.version}{updateState.percent !== null ? ` — ${updateState.percent}%` : "…"} Приложение перезапустится само.</span>
      </div>
    {:else if updateState.kind === "error"}
      <p class="error" role="alert">Не получилось обновиться: {updateState.message}</p>
    {/if}
    {#if syncError && status?.authorized}
      <p class="error" role="alert">{syncError}</p>
    {/if}
    {#if error}
      <p class="error" role="alert">{error}</p>
    {/if}

    {#if status && !status.client_id}
      <section class="card setup">
        <h1>Подключение Spotify</h1>
        <ol>
          <li>Открой <b>developer.spotify.com/dashboard</b> и создай приложение (Create app).</li>
          <li>В поле Redirect URI добавь: <code>{status.redirect_uri}</code></li>
          <li>В разделе APIs отметь <b>Web API</b> и сохрани.</li>
          <li>Скопируй <b>Client ID</b> из настроек приложения и вставь сюда.</li>
        </ol>
        <form class="inline" onsubmit={(e) => { e.preventDefault(); saveClientId(); }}>
          <label for="cid">Client ID</label>
          <input id="cid" bind:value={clientId} placeholder="например, 3f9c…" autocomplete="off" />
          <button class="primary" disabled={busy || !clientId.trim()}>Сохранить</button>
        </form>
      </section>
    {:else if status && !status.authorized}
      <section class="card setup">
        <h1>Войди в Spotify</h1>
        <p class="sub">Откроется браузер. После входа вернись сюда — музыка с телефона появится сама.</p>
        <div class="inline">
          <button class="primary" onclick={login} disabled={busy}>{busy ? "Жду вход в браузере…" : "Войти в Spotify"}</button>
          <button class="link" onclick={() => (status = status && { ...status, client_id: null })}>Изменить Client ID</button>
        </div>
      </section>
    {:else if !status}
      <p class="sub">Загрузка…</p>
    {:else}
      <section class="card now" aria-label="Сейчас играет">
        {#if track?.image_url}
          <img class="cover" src={track.image_url} alt="" />
        {:else}
          <div class="cover empty" aria-hidden="true">
            <svg width="36" height="36" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" stroke-width="1.6"><path d="M9 18V5l12-2v13"></path><circle cx="6" cy="18" r="3"></circle><circle cx="18" cy="16" r="3"></circle></svg>
          </div>
        {/if}
        <div class="meta grow">
          <span class="eyebrow">{track ? `Сейчас играет · ${playback?.device?.name ?? ""}` : "Ничего не играет"}</span>
          <span class="big">{track?.title ?? "Включи песню на телефоне"}</span>
          {#if track}
            <span class="sub">{track.artists.join(", ")} · {track.album}</span>
            <div class="mini-progress">
              <div class="track"><div class="fill" style:width={`${(position / track.duration_ms) * 100}%`}></div></div>
              <span class="sub mono">{formatTime(position)} / {formatTime(track.duration_ms)}</span>
            </div>
          {/if}
        </div>
        <button class="primary" onclick={showOverlay} disabled={busy}>Показать текст</button>
      </section>

      <div class="lists">
        <section aria-label="Очередь">
          <div class="list-head">
            <h2>Дальше в очереди</h2>
            <button class="link" onclick={() => refreshLibrary(true)} title="Спросить Spotify заново">Обновить</button>
          </div>
          {#if queueError}<p class="sub warn">{queueError}</p>{/if}
          {#if queue.length}
            <ul>{#each queue as item, i (item.track.id + i)}{@render queueRow(item, i)}{/each}</ul>
          {:else if !queueError}
            <p class="sub">Очередь пуста</p>
          {/if}
        </section>
        <section aria-label="Недавние">
          <h2>Недавно прослушанное</h2>
          {#if recentError}<p class="sub warn">{recentError}</p>{/if}
          {#if recent.length}
            <ul>{#each recent as item, i (item.track.id + i)}{@render trackRow(item, i + 1)}{/each}</ul>
          {:else if !recentError}
            <p class="sub">Пока пусто</p>
          {/if}
        </section>
      </div>
    {/if}
  </main>
</div>

<style>
  :global(body) { background: var(--bg); }
  .app { display: flex; min-height: 100vh; }
  .side {
    width: 260px;
    flex-shrink: 0;
    background: var(--panel);
    padding: 24px 18px;
    display: flex;
    flex-direction: column;
    gap: 22px;
  }
  .brand { font-size: 20px; font-weight: 800; }
  .group { display: flex; flex-direction: column; gap: 8px; }
  .label { font-size: 12px; color: var(--muted); text-transform: uppercase; letter-spacing: 1px; }
  .source, .device {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    font-size: 15px;
  }
  .source.active { border-color: var(--accent); background: #25223a; }
  .source[aria-disabled="true"] { color: var(--muted); }
  .device { background: var(--panel-2); border-color: transparent; }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: var(--muted); }
  .dot.on { background: var(--accent); }
  .dot.ring { background: transparent; border: 2px solid #6b6f82; }
  .state { font-size: 12px; color: var(--muted); }
  .source.active .state { color: var(--accent); }
  .grow { flex-grow: 1; min-width: 0; }
  .foot { margin-top: auto; display: flex; flex-direction: column; gap: 8px; }
  .update {
    display: flex; align-items: center; justify-content: space-between; gap: 16px;
    padding: 12px 16px; border-radius: 14px;
    background: color-mix(in srgb, var(--accent) 16%, transparent);
    border: 1px solid color-mix(in srgb, var(--accent) 45%, transparent);
    font-size: 14px;
  }
  .update .primary { padding: 8px 18px; }
  .main { flex-grow: 1; min-width: 0; padding: 28px 32px; display: flex; flex-direction: column; gap: 22px; }
  .card { background: var(--panel); border-radius: 14px; padding: 20px; }
  .setup h1 { margin: 0 0 12px; font-size: 24px; }
  .setup ol { margin: 0 0 18px; padding-left: 20px; line-height: 1.7; color: #d6d5e4; }
  code { background: var(--panel-2); padding: 2px 6px; border-radius: 4px; user-select: all; }
  .inline { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
  label { font-size: 14px; color: var(--muted); }
  input {
    flex: 1 1 260px;
    height: 44px;
    padding: 0 14px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--bg);
    color: var(--text);
    font: inherit;
  }
  .primary {
    height: 44px;
    padding: 0 22px;
    border: 0;
    border-radius: 999px;
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 700;
    cursor: pointer;
    white-space: nowrap;
  }
  .primary:disabled { opacity: 0.6; cursor: default; }
  .link { border: 0; background: none; color: var(--accent); padding: 0; text-align: left; cursor: pointer; text-decoration: underline; }
  .now { display: flex; align-items: center; gap: 20px; }
  .cover { width: 96px; height: 96px; border-radius: 10px; object-fit: cover; flex-shrink: 0; }
  .cover.empty { background: #2e2c48; display: flex; align-items: center; justify-content: center; }
  .meta { display: flex; flex-direction: column; gap: 4px; min-width: 0; }
  .eyebrow { font-size: 12px; color: var(--accent); text-transform: uppercase; letter-spacing: 1px; }
  .big { font-size: 24px; font-weight: 700; }
  .sub { font-size: 13px; color: var(--muted); }
  .mono { font-variant-numeric: tabular-nums; }
  .mini-progress { display: flex; align-items: center; gap: 10px; margin-top: 4px; }
  .mini-progress .track { width: 260px; height: 4px; background: var(--line); border-radius: 2px; overflow: hidden; }
  .mini-progress .fill { height: 100%; background: var(--accent); }
  .lists { display: flex; gap: 24px; flex-wrap: wrap; }
  .lists section { flex: 1 1 300px; min-width: 0; }
  h2 { margin: 0 0 10px; font-size: 16px; }
  .list-head { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; }
  .link {
    background: none; border: none; padding: 0; font: inherit; font-size: 13px;
    color: var(--muted); cursor: pointer;
  }
  .link:hover { color: var(--accent); }
  .warn { color: #ffb4a8; margin: 0 0 8px; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; align-items: center; gap: 12px; padding: 10px 12px; border-radius: 10px; background: var(--panel); }
  .row.playable {
    width: 100%;
    border: 0;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .row.playable:hover:not(:disabled), .row.playable:focus-visible { background: var(--panel-2); }
  .row.playable:disabled { cursor: default; opacity: 0.7; }
  .play-icon { flex-shrink: 0; color: var(--accent); opacity: 0; }
  .row.playable:hover:not(:disabled) .play-icon, .row.playable:focus-visible .play-icon { opacity: 1; }
  .num { width: 18px; font-size: 13px; color: #6b6f82; }
  .row .meta { flex-grow: 1; }
  .title { font-size: 15px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .badge { font-size: 11px; padding: 4px 8px; border-radius: 999px; white-space: nowrap; }
  .badge.synced { background: var(--badge-synced-bg); color: var(--accent); }
  .badge.plain { background: var(--badge-plain-bg); color: var(--badge-plain-fg); }
  .badge.none { background: var(--panel-2); color: var(--muted); }
  .swatches { display: flex; gap: 8px; flex-wrap: wrap; }
  .swatch {
    width: 30px;
    height: 30px;
    padding: 0;
    border-radius: 50%;
    border: 2px solid transparent;
    outline: 2px solid transparent;
    cursor: pointer;
  }
  .swatch.picked { border-color: var(--panel); outline-color: #fff; }
  .swatch.custom {
    position: relative;
    overflow: hidden;
    background: conic-gradient(#ff8fa3, #ffd166, #7cf2c4, #9db4ff, #b9a6ff, #ff8fa3);
  }
  .swatch.custom input { position: absolute; inset: 0; opacity: 0; cursor: pointer; }
  .segmented { display: flex; border: 1px solid var(--line); border-radius: 10px; overflow: hidden; }
  .segmented button {
    flex: 1;
    min-height: 36px;
    border: 0;
    background: transparent;
    color: var(--muted);
    font-size: 13px;
    cursor: pointer;
  }
  .segmented button.on { background: var(--accent); color: var(--accent-ink); font-weight: 500; }
  .check { display: flex; align-items: center; gap: 8px; font-size: 14px; color: var(--text); cursor: pointer; }
  .check input { flex: none; width: 18px; height: 18px; padding: 0; margin: 0; accent-color: var(--accent); }
  .visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
  .error { margin: 0; padding: 12px 14px; border-radius: 10px; background: #3a1f2a; color: #ffd0da; }
</style>
