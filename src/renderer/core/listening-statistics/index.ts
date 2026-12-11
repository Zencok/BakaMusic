import Store from "@/common/store";
import {
    getUserPreferenceIDB,
    getUserPreferenceIDBChecked,
    removeLegacyStatisticsPreferencesChecked,
    removeUserPreferenceIDB,
} from "@/renderer/utils/user-perference";
import { useMemo } from "react";
import {
    persistListeningStatisticsChanges,
    readListeningStatisticsState,
    replaceListeningStatisticsState,
} from "./database";
import {
    addListeningDuration,
    createEmptyListeningStatistics,
    getListeningStatisticsKey,
    getMostPlayedEntries,
    getRecentListeningEntries,
    IListeningStatisticsState,
    migrateLegacyListeningStatistics,
    normalizeListeningStatistics,
    recordListeningStatistics,
} from "./model";

const SAVE_DELAY_MS = 15_000;

const listeningStatisticsStore = new Store<IListeningStatisticsState>(
    createEmptyListeningStatistics(),
);

let saveTimer: ReturnType<typeof setTimeout> | null = null;
let pendingListeningSeconds = 0;
let persistenceGeneration = 0;
let persistenceQueue: Promise<void> = Promise.resolve();
let metaDirty = false;
let lifecycleListenersInstalled = false;
let initialized = false;
let identityMigrationActive = false;
let deferredListeningSeconds = 0;
const dirtyEntryKeys = new Set<string>();
const deletedEntryKeys = new Set<string>();

function cancelScheduledSave() {
    if (saveTimer) {
        clearTimeout(saveTimer);
        saveTimer = null;
    }
}

function enqueuePersistence(
    generation: number,
    operation: () => Promise<void>,
) {
    const execution = persistenceQueue.then(async () => {
        if (generation !== persistenceGeneration) {
            return false;
        }
        await operation();
        return generation === persistenceGeneration;
    });
    persistenceQueue = execution.then(() => undefined, () => undefined);
    return execution;
}

function schedulePersistence() {
    if (saveTimer) {
        return;
    }
    saveTimer = setTimeout(() => {
        saveTimer = null;
        void flushListeningStatistics();
    }, SAVE_DELAY_MS);
}

function markEntryChanges(
    previousState: IListeningStatisticsState,
    nextState: IListeningStatisticsState,
    changedKey: string,
) {
    dirtyEntryKeys.add(changedKey);
    deletedEntryKeys.delete(changedKey);

    if (
        previousState.entries[changedKey]
        || Object.keys(nextState.entries).length > Object.keys(previousState.entries).length
    ) {
        return;
    }

    Object.keys(previousState.entries).forEach((key) => {
        if (!nextState.entries[key]) {
            dirtyEntryKeys.delete(key);
            deletedEntryKeys.add(key);
        }
    });
}

function installLifecycleFlush() {
    if (lifecycleListenersInstalled || typeof window === "undefined") {
        return;
    }
    lifecycleListenersInstalled = true;
    const flush = () => {
        void flushListeningStatistics();
    };
    window.addEventListener("pagehide", flush);
    document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "hidden") {
            flush();
        }
    });
}

export async function setupListeningStatistics() {
    if (identityMigrationActive) {
        throw new Error("plugin_migration_busy");
    }
    const generation = ++persistenceGeneration;
    cancelScheduledSave();
    pendingListeningSeconds = 0;
    metaDirty = false;
    dirtyEntryKeys.clear();
    deletedEntryKeys.clear();
    installLifecycleFlush();

    await persistenceQueue;

    const [databaseState, storedStatistics, recentlyPlayed, playCountMap] =
        await Promise.all([
            readListeningStatisticsState().catch(() => null),
            getUserPreferenceIDB("listeningStatistics"),
            getUserPreferenceIDB("recentlyPlayList"),
            getUserPreferenceIDB("playCountMap"),
        ]);
    if (generation !== persistenceGeneration) {
        return;
    }

    const normalizedDatabaseState = normalizeListeningStatistics(databaseState);
    const normalizedLegacyState = normalizeListeningStatistics(storedStatistics);
    const statistics = normalizedDatabaseState
        ?? normalizedLegacyState
        ?? migrateLegacyListeningStatistics(recentlyPlayed ?? [], playCountMap ?? {});

    listeningStatisticsStore.setValue(statistics);
    initialized = true;

    const persistedVersion = (databaseState as { version?: unknown } | null)?.version;
    if (!normalizedDatabaseState || persistedVersion !== statistics.version) {
        await enqueuePersistence(generation, () =>
            replaceListeningStatisticsState(statistics));
    }

    if (generation === persistenceGeneration) {
        await Promise.all([
            removeUserPreferenceIDB("listeningStatistics"),
            removeUserPreferenceIDB("recentlyPlayList"),
            removeUserPreferenceIDB("playCountMap"),
        ]);
    }
}

export function recordPlayback(musicItem: IMusic.IMusicItem) {
    const previousState = listeningStatisticsStore.getValue();
    const nextState = recordListeningStatistics(previousState, musicItem);
    if (nextState === previousState) {
        return;
    }

    const key = getListeningStatisticsKey(musicItem);
    markEntryChanges(previousState, nextState, key);
    metaDirty = true;
    listeningStatisticsStore.setValue(nextState);
    schedulePersistence();
}

export function recordListeningDuration(elapsedSeconds: number) {
    if (!Number.isFinite(elapsedSeconds) || elapsedSeconds <= 0) {
        return;
    }
    if (identityMigrationActive) {
        deferredListeningSeconds += elapsedSeconds;
        return;
    }

    pendingListeningSeconds += elapsedSeconds;
    const completedSeconds = Math.floor(pendingListeningSeconds);
    if (!completedSeconds) {
        return;
    }

    pendingListeningSeconds -= completedSeconds;
    const nextStatistics = addListeningDuration(
        listeningStatisticsStore.getValue(),
        completedSeconds,
    );
    listeningStatisticsStore.setValue(nextStatistics);
    metaDirty = true;
    schedulePersistence();
}

export function getPlayCount(musicItem: IMusic.IMusicItem) {
    const key = getListeningStatisticsKey(musicItem);
    return listeningStatisticsStore.getValue().entries[key]?.playCount ?? 0;
}

export async function flushListeningStatistics() {
    if (identityMigrationActive) {
        return;
    }
    cancelScheduledSave();
    if (!metaDirty && !dirtyEntryKeys.size && !deletedEntryKeys.size) {
        return;
    }

    const generation = persistenceGeneration;
    const state = listeningStatisticsStore.getValue();
    const dirtyKeys = new Set(dirtyEntryKeys);
    const deletedKeys = new Set(deletedEntryKeys);
    metaDirty = false;
    dirtyEntryKeys.clear();
    deletedEntryKeys.clear();

    try {
        await enqueuePersistence(generation, () =>
            persistListeningStatisticsChanges(state, dirtyKeys, deletedKeys));
    } catch {
        if (generation === persistenceGeneration) {
            metaDirty = true;
            dirtyKeys.forEach((key) => dirtyEntryKeys.add(key));
            deletedKeys.forEach((key) => deletedEntryKeys.add(key));
            schedulePersistence();
        }
    }
}

export async function clearListeningStatistics() {
    if (identityMigrationActive) {
        throw new Error("plugin_migration_busy");
    }
    const generation = ++persistenceGeneration;
    cancelScheduledSave();
    pendingListeningSeconds = 0;
    metaDirty = false;
    dirtyEntryKeys.clear();
    deletedEntryKeys.clear();

    const emptyStatistics = createEmptyListeningStatistics();
    listeningStatisticsStore.setValue(emptyStatistics);
    await enqueuePersistence(generation, () =>
        replaceListeningStatisticsState(emptyStatistics));
}

async function migrationStatisticsState() {
    await persistenceQueue;
    if (initialized) {
        return listeningStatisticsStore.getValue();
    }
    const [persisted, legacy, recent, counts] = await Promise.all([
        readListeningStatisticsState(),
        getUserPreferenceIDBChecked("listeningStatistics"),
        getUserPreferenceIDBChecked("recentlyPlayList"),
        getUserPreferenceIDBChecked("playCountMap"),
    ]);
    return normalizeListeningStatistics(persisted)
        ?? normalizeListeningStatistics(legacy)
        ?? migrateLegacyListeningStatistics(recent ?? [], counts ?? {});
}

export async function preflightListeningStatisticsMigration(transform: (state: IListeningStatisticsState) => unknown) {
    transform(await migrationStatisticsState());
}

/** Serializes with pending saves and atomically replaces entries and summary metadata. */
export async function migrateListeningStatisticsChecked(
    transform: (state: IListeningStatisticsState) => IListeningStatisticsState,
    beforeWrite: (state: IListeningStatisticsState) => Promise<unknown>,
) {
    if (identityMigrationActive) {
        throw new Error("plugin_migration_busy");
    }
    identityMigrationActive = true;
    cancelScheduledSave();
    const generation = ++persistenceGeneration;
    try {
        const state = await migrationStatisticsState();
        await beforeWrite(state);
        const migrated = transform(state);
        listeningStatisticsStore.setValue(migrated);
        initialized = true;
        metaDirty = false;
        dirtyEntryKeys.clear();
        deletedEntryKeys.clear();
        try {
            await enqueuePersistence(generation, () => replaceListeningStatisticsState(migrated));
        } catch (error) {
            // Keep the merged live state for retries; never add old counts a second time.
            metaDirty = true;
            Object.keys(migrated.entries).forEach((key) => dirtyEntryKeys.add(key));
            Object.keys(state.entries).filter((key) => !migrated.entries[key])
                .forEach((key) => deletedEntryKeys.add(key));
            throw error;
        }
        await removeLegacyStatisticsPreferencesChecked();
    } finally {
        identityMigrationActive = false;
        const deferred = deferredListeningSeconds;
        deferredListeningSeconds = 0;
        if (deferred) {
            recordListeningDuration(deferred);
        }
    }
}

export function useListeningStatistics() {
    const statistics = listeningStatisticsStore.useValue();
    const { entries, recentKeys } = statistics;
    const recentEntries = useMemo(
        () => getRecentListeningEntries({ entries, recentKeys }),
        [entries, recentKeys],
    );
    const mostPlayedEntries = useMemo(
        () => getMostPlayedEntries({ entries }),
        [entries],
    );

    return {
        statistics,
        recentEntries,
        mostPlayedEntries,
    };
}

export type { IListeningStatisticsEntry } from "./model";
