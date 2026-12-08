import { hostApi } from "@/host-api";
import musicSheetDB from "./music-sheet/database";
import { importRawListeningStatisticsRows } from "./listening-statistics/database";
import { bulkPutUserPreferencesIDB } from "../utils/user-perference";

function isTauriDesktop() {
    return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Automatically imports legacy Electron v1 renderer databases (`localStorage`,
 * `musicSheetDB`, `userPerferenceDB`, `listeningStatisticsDB`) on first launch
 * before any frontend store reads Dexie.
 */
export async function migrateLegacyRendererDataIfNeeded(force = false): Promise<boolean> {
    if (!isTauriDesktop()) {
        return false;
    }

    const snapshot = await hostApi.migrationGetPendingRendererData(force);
    if (!snapshot) {
        return false;
    }

    // 1. LocalStorage keys (only populate missing keys unless forced)
    for (const [key, value] of Object.entries(snapshot.localStorage ?? {})) {
        if (force || localStorage.getItem(key) === null) {
            try {
                localStorage.setItem(key, value);
            } catch {
                // ignore quota or invalid key
            }
        }
    }

    // 2. MusicSheetDB (sheets, musicStore, sheetMusic, localMusicStore)
    const ms = snapshot.musicSheetDb;
    if (ms) {
        const sheets = (ms.sheets ?? []).filter(
            (row) => row && row.id !== undefined && row.id !== null,
        );
        const musicStore = (ms.musicStore ?? []).filter(
            (row) => row && typeof row.platform === "string" && row.id !== undefined && row.id !== null,
        );
        const sheetMusic = (ms.sheetMusic ?? []).filter(
            (row) =>
                row
                && row.sheetId !== undefined
                && row.sheetId !== null
                && typeof row.platform === "string"
                && row.musicId !== undefined
                && row.musicId !== null,
        );
        const localMusicStore = (ms.localMusicStore ?? []).filter(
            (row) => row && typeof row.platform === "string" && row.id !== undefined && row.id !== null,
        );

        if (sheets.length || musicStore.length || sheetMusic.length || localMusicStore.length) {
            await musicSheetDB.transaction(
                "readwrite",
                [
                    musicSheetDB.sheets,
                    musicSheetDB.musicStore,
                    musicSheetDB.sheetMusic,
                    musicSheetDB.localMusicStore,
                ],
                async () => {
                    if (sheets.length) {
                        await musicSheetDB.sheets.bulkPut(sheets as never[]);
                    }
                    if (musicStore.length) {
                        await musicSheetDB.musicStore.bulkPut(musicStore as never[]);
                    }
                    if (sheetMusic.length) {
                        await musicSheetDB.sheetMusic.bulkPut(sheetMusic as never[]);
                    }
                    if (localMusicStore.length) {
                        await musicSheetDB.localMusicStore.bulkPut(localMusicStore as never[]);
                    }
                },
            );
        }
    }

    // 3. UserPreferenceDB (starred sheets, play queue, downloaded list, etc.)
    const prefRows = (snapshot.userPreferenceDb ?? []).filter(
        (row): row is { key: string; value: unknown } =>
            Boolean(row && typeof row.key === "string" && row.key.length > 0),
    );
    if (prefRows.length) {
        await bulkPutUserPreferencesIDB(prefRows);
    }

    // 4. ListeningStatisticsDB (summary meta + per-track listening entries)
    const stats = snapshot.listeningStatisticsDb;
    if (stats) {
        const metaRows = (stats.meta ?? []).filter(
            (row) => row && typeof row.id === "string",
        );
        const entryRows = (stats.entries ?? []).filter(
            (row) => row && typeof row.key === "string",
        );
        await importRawListeningStatisticsRows(metaRows, entryRows);
    }

    await hostApi.migrationMarkRendererDone();
    return true;
}
