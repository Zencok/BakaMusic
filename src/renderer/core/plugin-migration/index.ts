import AppConfig from "@shared/app-config/renderer";
import type { IAppConfig } from "@/types/app-config";
import {
    getUserPreferenceChecked,
    getUserPreferenceIDBChecked,
    setUserPreferenceChecked,
    transformUserPreferencesChecked,
} from "@renderer/utils/user-perference";
import TrackPlayer from "../track-player";
import { beginDownloadIdentityMigration } from "../downloader";
import { reloadDownloadedMusicAfterMigration } from "../downloader/downloaded-sheet";
import { beginLibraryIdentityMigration, reloadMusicSheetsAfterMigration } from "../music-sheet/service";
import { migrateListeningStatisticsChecked, preflightListeningStatisticsMigration } from "../listening-statistics";
import { beginLinkedLyricIdentityMigration, clearLinkedLyricCache } from "../link-lyric";
import { createMigrationBackup } from "./backup";
import { type LibrarySnapshot, type PluginAliases, PluginIdentityMapper } from "./model";
import { migrateLibraryIdentities } from "./persistence";
import type { IListeningStatisticsState } from "../listening-statistics/model";

let running = false;
let suspended: { mapping: string; releases: Array<() => void> } | undefined;

/**
 * Call only after main successfully removes the retired installation. Explicit
 * removal keeps both committed and unmigrated data plus recovery snapshots;
 * it ends the matching failed operation's write guards without rolling back.
 */
export function releaseSuspendedPluginMigrationForRemoval(targetId: string): boolean {
    if (running || !suspended || typeof targetId !== "string" || !targetId) return false;
    const aliases: unknown = JSON.parse(suspended.mapping);
    if (!Array.isArray(aliases) || !aliases.length || !aliases.every((entry) =>
        Array.isArray(entry) && entry.length === 2 && typeof entry[0] === "string"
        && entry[0].length > 0 && entry[1] === targetId)) return false;
    const releases = suspended.releases;
    suspended = undefined;
    releases.reverse().forEach((release) => release());
    return true;
}

function preferenceValue(mapper: PluginIdentityMapper, key: keyof IUserPreference.IDBType, value: any) {
    if (key === "starredMusicSheets" && Array.isArray(value)) {
        return mapper.collectionList(value);
    }
    if (Array.isArray(value) && ["playList", "starredMusicSheets", "downloadedList"].includes(key)) {
        return mapper.mediaList(value);
    }
    return value;
}

function observeLibrary(mapper: PluginIdentityMapper, before: LibrarySnapshot) {
    before.music.forEach((item) => mapper.media(item));
    before.relations.forEach((item) => mapper.relation(item));
    before.sheets.forEach((item) => mapper.collection(item, true));
    before.localMusic.forEach((item) => mapper.media(item, true));
}

/**
 * Main pins aliases and the target before this is called, and removes the retired
 * script only after it resolves. Each store commits independently and can be retried.
 */
export async function migratePluginData(aliases: PluginAliases): Promise<void> {
    const mapper = new PluginIdentityMapper(aliases);
    const mapping = JSON.stringify(Object.entries(mapper.aliases).sort(([a], [b]) => a.localeCompare(b)));
    if (running || (suspended && suspended.mapping !== mapping)) {
        throw new Error("plugin_migration_busy");
    }
    running = true;
    const releases = suspended?.releases ?? [];
    let wrote = !!suspended;
    let succeeded = false;
    try {
        if (!suspended) {
            releases.push(beginDownloadIdentityMigration());
            releases.push(beginLibraryIdentityMigration());
            releases.push(beginLinkedLyricIdentityMigration());
            releases.push(TrackPlayer.beginPluginIdentityMigration());
        }
        const backup = createMigrationBackup(mapper.aliases);
        const preferenceKeys = ["playList", "starredMusicSheets", "downloadedList"] as const;
        const preflightPreferences = await Promise.all(preferenceKeys.map(async (key) => ({
            key, value: await getUserPreferenceIDBChecked(key),
        })));
        preflightPreferences.forEach(({ key, value }) => preferenceValue(mapper, key, value));
        await preflightListeningStatisticsMigration((state) => mapper.statistics(state));
        const preflightCurrent = getUserPreferenceChecked("currentMusic");
        const preflightOffsets = getUserPreferenceChecked("lyricOffset");
        if (preflightCurrent) {
            mapper.media(preflightCurrent);
        }
        const downloaded = await getUserPreferenceIDBChecked("downloadedList") ?? [];
        await migrateLibraryIdentities(mapper, downloaded, async (before) => {
            observeLibrary(mapper, await backup("library", before) as LibrarySnapshot);
            if (preflightOffsets) {
                mapper.offsets(preflightOffsets);
            }
        }, () => {
            wrote = true;
        });

        await transformUserPreferencesChecked(
            preferenceKeys,
            (key, value) => preferenceValue(mapper, key, value),
            async (rows) => {
                const original = await backup("preferences", rows) as typeof rows;
                original.forEach((row) => preferenceValue(mapper, row.key as keyof IUserPreference.IDBType, row.value));
            },
        );
        await migrateListeningStatisticsChecked(
            (state) => mapper.statistics(state),
            async (state) => {
                mapper.statistics(await backup("statistics", state) as IListeningStatisticsState);
            },
        );

        const localBefore = {
            currentMusic: getUserPreferenceChecked("currentMusic"),
            lyricOffset: getUserPreferenceChecked("lyricOffset"),
            playByIdPluginHash: getUserPreferenceChecked("playByIdPluginHash"),
            importMusicSheetPluginHash: getUserPreferenceChecked("importMusicSheetPluginHash"),
        };
        const originalLocal = await backup("localPreferences", localBefore) as typeof localBefore;
        if (originalLocal.currentMusic) {
            mapper.media(originalLocal.currentMusic);
        }
        // Compute every value before writing any localStorage entry.
        const currentMusic = localBefore.currentMusic ? mapper.media(localBefore.currentMusic) : null;
        const lyricOffset = localBefore.lyricOffset ? mapper.offsets(localBefore.lyricOffset) : null;
        if (currentMusic) {
            setUserPreferenceChecked("currentMusic", currentMusic);
        }
        if (lyricOffset) {
            setUserPreferenceChecked("lyricOffset", lyricOffset);
        }
        for (const key of ["playByIdPluginHash", "importMusicSheetPluginHash"] as const) {
            const value = localBefore[key];
            if (value) {
                setUserPreferenceChecked(key, mapper.plugin(value));
            }
        }

        const patch: IAppConfig = {};
        for (const key of ["playMusic.sourcePriority", "download.sourcePriority"] as const) {
            const priority = AppConfig.getConfig(key);
            if (Array.isArray(priority) && priority.some((id) => mapper.plugin(id) !== id)) {
                patch[key] = [...new Set(priority.map((id) => mapper.plugin(id)))];
            }
        }
        if (Object.keys(patch).length) {
            await backup("sourcePriorities", Object.fromEntries(Object.keys(patch).map((key) =>
                [key, AppConfig.getConfig(key as keyof IAppConfig)])));
            if (!await AppConfig.setConfig(patch)) {
                throw new Error("plugin_migration_persistence_failed");
            }
        }

        clearLinkedLyricCache();
        await reloadMusicSheetsAfterMigration();
        await reloadDownloadedMusicAfterMigration();
        await TrackPlayer.applyPluginIdentityMigration(
            (item) => mapper.media(item),
            (items) => mapper.mediaList(items),
        );
        succeeded = true;
    } finally {
        running = false;
        if (succeeded || !wrote) {
            suspended = undefined;
            releases.reverse().forEach((release) => release());
        } else {
            // Until retry succeeds, cached pre-migration objects must not write old identities.
            suspended = { mapping, releases };
        }
    }
}
