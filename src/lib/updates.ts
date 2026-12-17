// Проверка обновлений: приложение смотрит latest.json последнего релиза
// на GitHub. Если там версия новее — меню показывает плашку «Обновить».
// Установщик подписан ключом проекта, чужой файл плагин не поставит.
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

export type UpdateState =
  | { kind: "none" }
  | { kind: "available"; version: string; update: Update }
  | { kind: "downloading"; version: string; percent: number | null }
  | { kind: "error"; message: string };

/** Новая версия или null. Ошибки сети молча игнорируем: это фоновая проверка. */
export async function findUpdate(): Promise<UpdateState> {
  try {
    const update = await check();
    return update ? { kind: "available", version: update.version, update } : { kind: "none" };
  } catch (e) {
    console.warn("проверка обновлений:", e);
    return { kind: "none" };
  }
}

/** Скачивает, ставит и перезапускает. onProgress — проценты, если сервер сообщил размер. */
export async function installUpdate(update: Update, onProgress: (percent: number | null) => void): Promise<void> {
  let total = 0;
  let done = 0;
  await update.downloadAndInstall((event) => {
    if (event.event === "Started") total = event.data.contentLength ?? 0;
    if (event.event === "Progress") {
      done += event.data.chunkLength;
      onProgress(total ? Math.min(100, Math.round((done / total) * 100)) : null);
    }
  });
  // На Windows установщик сам закрывает приложение; на других системах перезапускаем.
  await relaunch();
}
