import { useSyncExternalStore } from "react";
import {
    hostApi,
    normalizeHostError,
    type AppInfo,
    type AudioOutputDevice,
    type HistoryEntry,
    type InstalledPluginSummary,
    type LyricLine,
    type MediaTrack,
    type ParsedLyricPayload,
    type PlaybackCapabilities,
    type PlaybackSnapshot,
    type PluginDescriptor,
    type ResolverBinding,
    type SearchKind,
    type StoredPlaylist,
} from "@host/index";

export type PlayMode = "list" | "single" | "shuffle";

export const QUALITY_ORDER = [
    "master",
    "atmos_plus",
    "atmos",
    "dolby",
    "hires",
    "flac24bit",
    "flac",
    "320k",
    "192k",
    "128k",
] as const;

export interface AppStoreSnapshot {
    initialized: boolean;
    appInfo: AppInfo | null;
    capabilities: PlaybackCapabilities | null;
    devices: AudioOutputDevice[];
    config: Record<string, unknown>;
    loadedPlugins: PluginDescriptor[];
    installedPlugins: InstalledPluginSummary[];
    bindings: ResolverBinding[];
    playlists: StoredPlaylist[];
    favoriteKeys: Set<string>;
    history: HistoryEntry[];
    localFolders: string[];
    localTracks: MediaTrack[];
    queue: MediaTrack[];
    currentIndex: number;
    playMode: PlayMode;
    preferredQuality: string;
    activeQuality: string | null;
    resolving: boolean;
    playbackError: string | null;
    snapshot: PlaybackSnapshot;
    lyrics: ParsedLyricPayload | null;
    activeLyricIndex: number;
    immersiveOpen: boolean;
    queueDrawerOpen: boolean;
}

const DEFAULT_SNAPSHOT: PlaybackSnapshot = {
    generation: 0,
    sourceId: "",
    state: "none",
    currentTime: 0,
    duration: 0,
    volume: 1,
    speed: 1,
    pitchSemitones: 0,
    loopEnabled: false,
    ended: false,
    audioDeviceRemoved: false,
    audioDeviceAdded: false,
};

let state: AppStoreSnapshot = {
    initialized: false,
    appInfo: null,
    capabilities: null,
    devices: [],
    config: {},
    loadedPlugins: [],
    installedPlugins: [],
    bindings: [],
    playlists: [],
    favoriteKeys: new Set(),
    history: [],
    localFolders: [],
    localTracks: [],
    queue: [],
    currentIndex: -1,
    playMode: "list",
    preferredQuality: "flac",
    activeQuality: null,
    resolving: false,
    playbackError: null,
    snapshot: DEFAULT_SNAPSHOT,
    lyrics: null,
    activeLyricIndex: -1,
    immersiveOpen: false,
    queueDrawerOpen: false,
};

const listeners = new Set<() => void>();
let lastHandledEndedGeneration = -1;
let playRequestSequence = 0;

function emit() {
    listeners.forEach((listener) => listener());
}

function setState(updater: (prev: AppStoreSnapshot) => AppStoreSnapshot) {
    state = updater(state);
    emit();
}

export function trackKey(track: Pick<MediaTrack, "platform" | "id">): string {
    return `${track.platform}:${typeof track.id}:${String(track.id)}`;
}

export function getSearchableProviders(kind: SearchKind): PluginDescriptor[] {
    return state.loadedPlugins.filter((plugin) => {
        if (plugin.manifest.kind !== "provider") return false;
        if (!plugin.manifest.capabilities.includes("search")) return false;
        const supported = plugin.manifest.supportedSearchType;
        return !supported || supported.includes(kind);
    });
}

function findActiveLyricIndex(lines: LyricLine[] | undefined, currentTimeSec: number): number {
    if (!lines || lines.length === 0) return -1;
    const ms = currentTimeSec * 1000;
    let active = -1;
    for (let i = 0; i < lines.length; i += 1) {
        if (lines[i].startTime <= ms) {
            active = i;
        } else {
            break;
        }
    }
    return active;
}

function syncNowPlayingToHost(nextState: AppStoreSnapshot) {
    const track = nextState.queue[nextState.currentIndex] ?? null;
    const line =
        nextState.lyrics?.lines && nextState.activeLyricIndex >= 0
            ? nextState.lyrics.lines[nextState.activeLyricIndex]
            : null;
    void hostApi
        .playbackPublishNowPlaying({
            track,
            lyrics: nextState.lyrics,
            currentLyricLine: line?.text ?? null,
            currentLyricTranslation: line?.translation ?? null,
        })
        .catch(() => undefined);
}

function buildQualityCandidates(track: MediaTrack, preferred: string): string[] {
    const declared =
        track.qualities && typeof track.qualities === "object"
            ? Object.keys(track.qualities)
            : [];
    const base = [preferred, ...QUALITY_ORDER.filter((q) => q !== preferred)];
    if (declared.length === 0) {
        return base;
    }
    const filtered = base.filter((q) => declared.includes(q));
    return filtered.length > 0 ? filtered : declared;
}

export const appStore = {
    subscribe(listener: () => void) {
        listeners.add(listener);
        return () => {
            listeners.delete(listener);
        };
    },

    getSnapshot() {
        return state;
    },

    async bootstrap() {
        if (state.initialized) return;
        try {
            const [
                appInfo,
                capabilities,
                snapshot,
                config,
                loadedPlugins,
                installedPlugins,
                bindings,
                playlists,
                favTracks,
                history,
                localFolders,
                localTracks,
            ] = await Promise.all([
                hostApi.appInfo(),
                hostApi.playbackCapabilities(),
                hostApi.playbackSnapshot(),
                hostApi.configGetAll(),
                hostApi.pluginsList(),
                hostApi.pluginsListInstalled(),
                hostApi.pluginsListBindings(),
                hostApi.playlistsList(),
                hostApi.playlistsTracks("favorites"),
                hostApi.historyList(100),
                hostApi.localFoldersList(),
                hostApi.localTracksList(),
            ]);

            let devices: AudioOutputDevice[] = [];
            try {
                devices = await hostApi.playbackDevices();
            } catch {
                devices = [{ id: "auto", description: "System Default", isDefault: true }];
            }

            const preferredQuality =
                typeof config["playMusic.preferredQuality"] === "string"
                    ? (config["playMusic.preferredQuality"] as string)
                    : "flac";

            setState((prev) => ({
                ...prev,
                initialized: true,
                appInfo,
                capabilities,
                devices,
                config,
                loadedPlugins,
                installedPlugins,
                bindings,
                playlists,
                favoriteKeys: new Set(favTracks.map(trackKey)),
                history,
                localFolders,
                localTracks,
                preferredQuality,
                snapshot,
            }));

            void hostApi.onPluginsUpdated(() => {
                void appStore.refreshPlugins();
            });
            void hostApi.onLibraryUpdated(() => {
                void appStore.refreshLibrary();
            });
            void hostApi.onConfigUpdated(({ key, value }) => {
                setState((prev) => ({
                    ...prev,
                    config: { ...prev.config, [key]: value },
                    preferredQuality:
                        key === "playMusic.preferredQuality" && typeof value === "string"
                            ? value
                            : prev.preferredQuality,
                }));
            });
            void hostApi.onPlaybackSnapshot((nextSnap) => {
                const prevIdx = state.activeLyricIndex;
                const nextIdx = findActiveLyricIndex(state.lyrics?.lines, nextSnap.currentTime);
                setState((prev) => ({
                    ...prev,
                    snapshot: nextSnap,
                    activeLyricIndex: nextIdx,
                    playbackError:
                        nextSnap.state === "error" && nextSnap.error
                            ? nextSnap.error
                            : prev.playbackError,
                }));
                if (nextIdx !== prevIdx) {
                    syncNowPlayingToHost(state);
                }
                if (
                    nextSnap.ended &&
                    nextSnap.generation > 0 &&
                    nextSnap.generation !== lastHandledEndedGeneration
                ) {
                    lastHandledEndedGeneration = nextSnap.generation;
                    if (state.playMode === "single") {
                        void appStore.seek(0).then(() => appStore.resume());
                    } else {
                        void appStore.playNext();
                    }
                }
            });
        } catch (err) {
            setState((prev) => ({
                ...prev,
                initialized: true,
                playbackError: normalizeHostError(err).message,
            }));
        }
    },

    async refreshPlugins() {
        const [loadedPlugins, installedPlugins, bindings] = await Promise.all([
            hostApi.pluginsList(),
            hostApi.pluginsListInstalled(),
            hostApi.pluginsListBindings(),
        ]);
        setState((prev) => ({ ...prev, loadedPlugins, installedPlugins, bindings }));
    },

    async refreshLibrary() {
        const [playlists, favTracks, history, localFolders, localTracks] = await Promise.all([
            hostApi.playlistsList(),
            hostApi.playlistsTracks("favorites"),
            hostApi.historyList(100),
            hostApi.localFoldersList(),
            hostApi.localTracksList(),
        ]);
        setState((prev) => ({
            ...prev,
            playlists,
            favoriteKeys: new Set(favTracks.map(trackKey)),
            history,
            localFolders,
            localTracks,
        }));
    },

    async refreshDevices() {
        const devices = await hostApi.playbackDevices();
        setState((prev) => ({ ...prev, devices }));
    },

    async setConfig(key: string, value: unknown) {
        await hostApi.configSet(key, value);
        setState((prev) => ({
            ...prev,
            config: { ...prev.config, [key]: value },
            preferredQuality:
                key === "playMusic.preferredQuality" && typeof value === "string"
                    ? value
                    : prev.preferredQuality,
        }));
    },

    setImmersiveOpen(open: boolean) {
        setState((prev) => ({ ...prev, immersiveOpen: open }));
    },

    setQueueDrawerOpen(open: boolean) {
        setState((prev) => ({ ...prev, queueDrawerOpen: open }));
    },

    cyclePlayMode() {
        const order: PlayMode[] = ["list", "single", "shuffle"];
        const next = order[(order.indexOf(state.playMode) + 1) % order.length];
        setState((prev) => ({ ...prev, playMode: next }));
    },

    async toggleFavorite(track: MediaTrack) {
        await hostApi.favoritesToggle(track);
        await appStore.refreshLibrary();
    },

    async playTrack(track: MediaTrack, nextQueue?: MediaTrack[]) {
        const requestId = ++playRequestSequence;
        let queue = nextQueue ? [...nextQueue] : [...state.queue];
        let index = queue.findIndex((item) => trackKey(item) === trackKey(track));
        if (index < 0) {
            queue = [...queue, track];
            index = queue.length - 1;
        }

        setState((prev) => ({
            ...prev,
            queue,
            currentIndex: index,
            resolving: true,
            playbackError: null,
            activeQuality: null,
            lyrics: null,
            activeLyricIndex: -1,
        }));
        syncNowPlayingToHost(state);

        try {
            const sourceId = trackKey(track);
            let playableUrl = track.localPath ?? "";
            let headers: Record<string, string> | undefined;
            let resolvedQuality: string | null = track.localPath ? "local" : null;

            if (!playableUrl) {
                const candidates = buildQualityCandidates(track, state.preferredQuality);
                let lastError: string | null = null;
                for (const quality of candidates) {
                    if (requestId !== playRequestSequence) return;
                    try {
                        const res = await hostApi.pluginsResolveMedia(track.platform, track, quality);
                        if (res && typeof res.url === "string" && res.url.trim().length > 0) {
                            playableUrl = res.url.trim();
                            headers = res.headers;
                            resolvedQuality = res.quality ?? quality;
                            break;
                        }
                    } catch (err) {
                        lastError = normalizeHostError(err).message;
                    }
                }
                if (!playableUrl) {
                    throw new Error(lastError ?? "未解析到可用音频地址（请确认已绑定音源解析器或登录账号）");
                }
            }

            if (requestId !== playRequestSequence) return;

            await hostApi.playbackCommand({
                operation: "load",
                sourceId,
                url: playableUrl,
                headers,
            });
            const snap = await hostApi.playbackCommand({
                operation: "play",
                sourceId,
            });

            if (requestId !== playRequestSequence) return;

            setState((prev) => ({
                ...prev,
                resolving: false,
                activeQuality: resolvedQuality,
                snapshot: snap,
            }));

            void hostApi.historyRecord(track).then(() => appStore.refreshLibrary()).catch(() => undefined);
            void appStore.loadLyricsForTrack(track, requestId);
        } catch (err) {
            if (requestId !== playRequestSequence) return;
            setState((prev) => ({
                ...prev,
                resolving: false,
                playbackError: normalizeHostError(err).message,
            }));
        }
    },

    async loadLyricsForTrack(track: MediaTrack, requestId: number) {
        const provider = state.loadedPlugins.find((p) => p.id === track.platform);
        if (!provider || !provider.manifest.capabilities.includes("lyrics.get")) {
            return;
        }
        try {
            const payload = await hostApi.pluginsInvoke<ParsedLyricPayload | null>(
                track.platform,
                "lyrics.get",
                { entity: track },
            );
            if (requestId !== playRequestSequence || !payload) return;
            const activeLyricIndex = findActiveLyricIndex(payload.lines, state.snapshot.currentTime);
            setState((prev) => ({
                ...prev,
                lyrics: payload,
                activeLyricIndex,
            }));
            syncNowPlayingToHost(state);
        } catch {
            // Lyric fetch failures must never interrupt playback.
        }
    },

    async togglePlayPause() {
        const current = state.queue[state.currentIndex];
        const sourceId = current ? trackKey(current) : state.snapshot.sourceId;
        const op = state.snapshot.state === "playing" ? "pause" : "play";
        const snap = await hostApi.playbackCommand({ operation: op, sourceId });
        setState((prev) => ({ ...prev, snapshot: snap }));
    },

    async resume() {
        const current = state.queue[state.currentIndex];
        const sourceId = current ? trackKey(current) : state.snapshot.sourceId;
        const snap = await hostApi.playbackCommand({ operation: "play", sourceId });
        setState((prev) => ({ ...prev, snapshot: snap }));
    },

    async seek(seconds: number) {
        const current = state.queue[state.currentIndex];
        const sourceId = current ? trackKey(current) : state.snapshot.sourceId;
        const snap = await hostApi.playbackCommand({ operation: "seek", sourceId, seconds });
        const activeLyricIndex = findActiveLyricIndex(state.lyrics?.lines, seconds);
        setState((prev) => ({ ...prev, snapshot: snap, activeLyricIndex }));
        syncNowPlayingToHost(state);
    },

    async setVolume(volume: number) {
        const sourceId = state.snapshot.sourceId;
        const snap = await hostApi.playbackCommand({ operation: "volume", sourceId, volume });
        setState((prev) => ({ ...prev, snapshot: snap }));
    },

    async setSpeed(speed: number) {
        const sourceId = state.snapshot.sourceId;
        const snap = await hostApi.playbackCommand({ operation: "speed", sourceId, speed });
        setState((prev) => ({ ...prev, snapshot: snap }));
    },

    async setPitch(semitones: number) {
        const sourceId = state.snapshot.sourceId;
        const snap = await hostApi.playbackCommand({ operation: "pitch", sourceId, semitones });
        setState((prev) => ({ ...prev, snapshot: snap }));
    },

    async setOutputDevice(deviceId: string) {
        const sourceId = state.snapshot.sourceId;
        await hostApi.playbackCommand({ operation: "output-device", sourceId, deviceId });
        await appStore.setConfig("playMusic.outputDevice", deviceId);
    },

    async setAudioExclusive(enabled: boolean) {
        const sourceId = state.snapshot.sourceId;
        await hostApi.playbackCommand({ operation: "audio-exclusive", sourceId, enabled });
        await appStore.setConfig("playMusic.wasapiExclusive", enabled);
    },

    async playNext() {
        if (state.queue.length === 0) return;
        let nextIndex = state.currentIndex + 1;
        if (state.playMode === "shuffle" && state.queue.length > 1) {
            do {
                nextIndex = Math.floor(Math.random() * state.queue.length);
            } while (nextIndex === state.currentIndex);
        } else if (nextIndex >= state.queue.length) {
            nextIndex = 0;
        }
        await appStore.playTrack(state.queue[nextIndex], state.queue);
    },

    async playPrev() {
        if (state.queue.length === 0) return;
        const prevIndex =
            state.currentIndex <= 0 ? state.queue.length - 1 : state.currentIndex - 1;
        await appStore.playTrack(state.queue[prevIndex], state.queue);
    },

    clearQueue() {
        setState((prev) => ({ ...prev, queue: [], currentIndex: -1 }));
        void hostApi.playbackCommand({ operation: "stop", sourceId: "" }).catch(() => undefined);
    },
};

export function useAppStore(): AppStoreSnapshot {
    return useSyncExternalStore(appStore.subscribe, appStore.getSnapshot);
}
