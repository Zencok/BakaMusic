import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface AppInfo {
    name: string;
    version: string;
    platform: string;
    arch: string;
    runtime: string;
    windowLabel: string;
}

export type SearchKind = "music" | "album" | "artist" | "sheet" | "lyric";

export interface PluginUserVariable {
    key: string;
    name?: string;
    hint?: string;
}

export interface PluginManifest {
    apiVersion: number;
    kind: "provider" | "resolver";
    id: string;
    name: string;
    author: string;
    version: string;
    sourceId?: string;
    sources?: string[];
    capabilities: string[];
    supportedSearchType?: SearchKind[];
    supportedQualities?: string[];
    userVariables?: PluginUserVariable[];
    [key: string]: unknown;
}

export interface PluginDescriptor {
    id: string;
    manifest: PluginManifest;
    protocolVersion: number;
    runtime: string;
}

export interface InstalledPluginSummary {
    id: string;
    manifest: PluginManifest;
    sourceUrl?: string | null;
    enabled: boolean;
    loaded: boolean;
    sortOrder: number;
    settings: Record<string, string>;
    installedAt: number;
}

export interface ResolverBinding {
    providerId: string;
    resolverId: string;
}

export interface SearchRequest {
    pluginId: string;
    query: string;
    kind: SearchKind;
    cursor?: string | null;
    limit?: number;
    context?: Record<string, unknown>;
}

export interface MediaTrack {
    id: string | number;
    platform: string;
    title: string;
    artist?: string;
    album?: string;
    artwork?: string;
    duration?: number;
    localPath?: string;
    qualities?: Record<string, unknown>;
    [key: string]: unknown;
}

export interface MediaCollection {
    id: string | number;
    platform: string;
    type?: string;
    kind?: string;
    title?: string;
    name?: string;
    artist?: string;
    artwork?: string;
    avatar?: string;
    description?: string;
    worksNum?: number;
    playCount?: number;
    date?: string;
    [key: string]: unknown;
}

export interface PageResult<T = Record<string, unknown>> {
    items: T[];
    nextCursor: string | null;
    total?: number;
    entity?: MediaCollection;
    pinned?: Record<string, unknown>[];
}

export interface ResolvedMediaSource {
    url: string;
    headers?: Record<string, string>;
    quality?: string;
    userAgent?: string;
    [key: string]: unknown;
}

export interface LyricWord {
    startTime: number;
    endTime: number;
    word: string;
}

export interface LyricLine {
    startTime: number;
    endTime?: number;
    text: string;
    translation?: string;
    romanization?: string;
    isBackground?: boolean;
    isDuet?: boolean;
    words?: LyricWord[];
}

export interface ParsedLyricPayload {
    rawLrc?: string;
    translation?: string;
    romanization?: string;
    lines?: LyricLine[];
    parserBackend?: string;
    [key: string]: unknown;
}

export interface StoredPlaylist {
    id: string;
    title: string;
    description?: string | null;
    artwork?: string | null;
    trackCount: number;
    createdAt: number;
    updatedAt: number;
}

export interface HistoryEntry {
    id: number;
    providerId: string;
    track: MediaTrack;
    playedAt: number;
}

export interface BackupDocument {
    version: number;
    exportedAt: number;
    config: Record<string, unknown>;
    resolverBindings: ResolverBinding[];
    playlists: Array<{
        id: string;
        title: string;
        description?: string | null;
        artwork?: string | null;
        tracks: MediaTrack[];
    }>;
}

export type EngineKind = "libmpv" | "rust-native" | "stub";
export type PlaybackState = "none" | "buffering" | "playing" | "paused" | "error";

export interface PlaybackCapabilities {
    available: boolean;
    engine: EngineKind;
    version?: string | null;
    supportsExclusive: boolean;
    supportsVideo: boolean;
    decoders: string[];
}

export interface PlaybackSnapshot {
    generation: number;
    sourceId: string;
    state: PlaybackState;
    currentTime: number;
    duration: number;
    volume: number;
    speed: number;
    pitchSemitones: number;
    loopEnabled: boolean;
    ended: boolean;
    error?: string;
    errorKind?: "playback" | "audio-device";
    audioDeviceRemoved: boolean;
    audioDeviceAdded: boolean;
}

export interface NowPlayingState {
    track?: MediaTrack | null;
    lyrics?: ParsedLyricPayload | null;
    currentLyricLine?: string | null;
    currentLyricTranslation?: string | null;
}

export type PlaybackCommand =
    | { operation: "load"; sourceId: string; url: string; headers?: Record<string, string> }
    | { operation: "play"; sourceId: string }
    | { operation: "pause"; sourceId: string }
    | { operation: "stop"; sourceId: string }
    | { operation: "seek"; sourceId: string; seconds: number }
    | { operation: "volume"; sourceId: string; volume: number }
    | { operation: "speed"; sourceId: string; speed: number }
    | { operation: "pitch"; sourceId: string; semitones: number }
    | { operation: "loop"; sourceId: string; enabled: boolean }
    | { operation: "output-device"; sourceId: string; deviceId: string }
    | { operation: "audio-exclusive"; sourceId: string; enabled: boolean };

type DoviCommand = PlaybackCommand | { operation: "visibility"; sourceId: string; visible: boolean; serial: number };

export interface AudioOutputDevice {
    id: string;
    description: string;
    isDefault: boolean;
}

export interface HostCommandError {
    code: string;
    message: string;
}

export function normalizeHostError(error: unknown): HostCommandError {
    if (error && typeof error === "object" && "message" in error) {
        const record = error as { code?: unknown; message?: unknown };
        return {
            code: typeof record.code === "string" ? record.code : "host_error",
            message: String(record.message),
        };
    }
    return {
        code: "host_error",
        message: typeof error === "string" ? error : "Unknown host error",
    };
}

export const HOST_EVENTS = {
    pluginsUpdated: "baka://plugins/updated",
    playbackSnapshot: "baka://playback/snapshot",
    nowPlaying: "baka://playback/now-playing",
    configUpdated: "baka://config/updated",
    libraryUpdated: "baka://library/updated",
    downloadProgress: "baka://download/progress",
    playbackLog: "baka://plugins/playback-log",
    localWatcherAdd: "baka://local-watcher/add",
    localWatcherRemove: "baka://local-watcher/remove",
    openFile: "baka://app/open-file",
} as const;

export const hostApi = {
    appInfo: () => invoke<AppInfo>("app_info"),
    configGetAll: () => invoke<Record<string, unknown>>("config_get_all"),
    configSet: (key: string, value: unknown) => invoke<void>("config_set", { key, value }),

    pluginsList: () => invoke<PluginDescriptor[]>("plugins_list"),
    pluginsListInstalled: () => invoke<InstalledPluginSummary[]>("plugins_list_installed"),
    pluginsInspect: (code: string, settings?: Record<string, unknown>) =>
        invoke<PluginDescriptor>("plugins_inspect", { code, settings }),
    pluginsInstall: (input: {
        code: string;
        sourceUrl?: string;
        settings?: Record<string, unknown>;
        kind?: "auto" | "v2" | "lx";
    }) => invoke<PluginDescriptor>("plugins_install", { input }),
    pluginsInstallRemote: (url: string, kind?: "auto" | "v2" | "lx") =>
        invoke<PluginDescriptor[]>("plugins_install_remote", { url, kind }),
    pluginsSetEnabled: (pluginId: string, enabled: boolean) =>
        invoke<void>("plugins_set_enabled", { pluginId, enabled }),
    pluginsUpdateSettings: (pluginId: string, settings: Record<string, string>) =>
        invoke<void>("plugins_update_settings", { pluginId, settings }),
    pluginsUninstall: (pluginId: string) => invoke<void>("plugins_uninstall", { pluginId }),
    pluginsListBindings: () => invoke<ResolverBinding[]>("plugins_list_bindings"),
    pluginsSetBinding: (providerId: string, resolverId: string | null) =>
        invoke<void>("plugins_set_binding", { providerId, resolverId }),
    pluginsInvoke: <T = unknown>(pluginId: string, capability: string, request: Record<string, unknown>) =>
        invoke<T>("plugins_invoke", { pluginId, capability, request }),
    pluginsSearch: <T = Record<string, unknown>>(request: SearchRequest) =>
        invoke<PageResult<T>>("plugins_search", { request }),
    pluginsResolveMedia: (providerId: string, entity: MediaTrack, quality: string) =>
        invoke<ResolvedMediaSource>("plugins_resolve_media", { providerId, entity, quality }),

    playlistsList: () => invoke<StoredPlaylist[]>("playlists_list"),
    playlistsCreate: (title: string, description?: string) =>
        invoke<StoredPlaylist>("playlists_create", { title, description }),
    playlistsRename: (playlistId: string, title: string) =>
        invoke<void>("playlists_rename", { playlistId, title }),
    playlistsDelete: (playlistId: string) => invoke<void>("playlists_delete", { playlistId }),
    playlistsTracks: (playlistId: string) => invoke<MediaTrack[]>("playlists_tracks", { playlistId }),
    playlistsAddTracks: (playlistId: string, tracks: MediaTrack[]) =>
        invoke<number>("playlists_add_tracks", { playlistId, tracks }),
    playlistsRemoveTrack: (playlistId: string, providerId: string, trackId: string | number) =>
        invoke<boolean>("playlists_remove_track", { playlistId, providerId, trackId }),
    favoritesToggle: (track: MediaTrack) => invoke<boolean>("favorites_toggle", { track }),

    historyRecord: (track: MediaTrack) => invoke<void>("history_record", { track }),
    historyList: (limit?: number) => invoke<HistoryEntry[]>("history_list", { limit }),
    historyClear: () => invoke<void>("history_clear"),

    localFoldersList: () => invoke<string[]>("local_folders_list"),
    localFoldersAdd: (folderPath: string) => invoke<void>("local_folders_add", { folderPath }),
    localFoldersRemove: (folderPath: string) => invoke<void>("local_folders_remove", { folderPath }),
    localTracksScan: () => invoke<MediaTrack[]>("local_tracks_scan"),
    localTracksList: () => invoke<MediaTrack[]>("local_tracks_list"),

    backupExport: () => invoke<BackupDocument>("backup_export"),
    backupImport: (document: BackupDocument) =>
        invoke<{ playlists: number; tracks: number }>("backup_import", { document }),

    playbackCapabilities: () => invoke<PlaybackCapabilities>("playback_capabilities"),
    playbackSnapshot: () => invoke<PlaybackSnapshot>("playback_snapshot"),
    playbackDevices: () => invoke<AudioOutputDevice[]>("playback_devices"),
    playbackCommand: (command: PlaybackCommand) => invoke<PlaybackSnapshot>("playback_command", { command }),
    videoProxyRegister: (url: string, headers: Record<string, string>) =>
        invoke<{ id: string; url: string }>("video_proxy_register", { url, headers }),
    videoProxyRelease: (id: string) => invoke<void>("video_proxy_release", { id }),
    doviOpen: (sourceId: string, url: string, headers: Record<string, string>, volume: number) =>
        invoke<{ id: string; url: string }>("dovi_open", { sourceId, url, headers, volume }),
    doviCommand: (id: string, command: DoviCommand) => invoke<void>("dovi_command", { id, command }),
    doviClose: (id: string) => invoke<void>("dovi_close", { id }),
    doviProbe: (url: string, headers: Record<string, string>) =>
        invoke<boolean>("dovi_probe", { url, headers }),
    playbackGetNowPlaying: () => invoke<NowPlayingState>("playback_get_now_playing"),
    playbackPublishNowPlaying: (payload: NowPlayingState) =>
        invoke<void>("playback_publish_now_playing", { payload }),

    windowToggle: (label: "main" | "lyrics" | "minimode") => invoke<boolean>("window_toggle", { label }),
    windowSetVisible: (label: "main" | "lyrics" | "minimode", visible: boolean) =>
        invoke<boolean>("window_set_visible", { label, visible }),
    setLyricsClickThrough: (ignore: boolean) => invoke<void>("window_set_lyrics_click_through", { ignore }),

    appExit: () => invoke<void>("app_exit"),
    appPaths: () =>
        invoke<{
            userData: string;
            temp: string;
            downloads: string;
            res: string;
            home: string;
            music: string;
            documents: string;
            desktop: string;
            pictures: string;
            videos: string;
            logs: string;
        }>("app_paths"),

    shellOpenExternal: (url: string) => invoke<void>("shell_open_external", { url }),
    shellOpenPath: (path: string) => invoke<void>("shell_open_path", { path }),
    shellShowInFolder: (path: string) => invoke<boolean>("shell_show_in_folder", { path }),

    fsReadText: (path: string) => invoke<string>("fs_read_text", { path }),
    fsWriteText: (path: string, content: string) => invoke<void>("fs_write_text", { path, content }),
    fsStat: (path: string) => invoke<{ exists: boolean; isFile: boolean; isDir: boolean }>("fs_stat", { path }),
    fsRemove: (path: string) => invoke<boolean>("fs_remove", { path }),
    fsTrash: (path: string) => invoke<boolean>("fs_trash", { path }),

    dialogOpen: (options: {
        title?: string;
        defaultPath?: string;
        filters?: Array<{ name: string; extensions: string[] }>;
        directory?: boolean;
        multiple?: boolean;
    }) => invoke<{ canceled: boolean; filePaths: string[] }>("dialog_open", { options }),
    dialogSave: (options: {
        title?: string;
        defaultPath?: string;
        filters?: Array<{ name: string; extensions: string[] }>;
    }) => invoke<{ canceled: boolean; filePath?: string }>("dialog_save", { options }),

    pluginsInstallLocalFile: (filePath: string, kind?: "auto" | "v2" | "lx") =>
        invoke<PluginDescriptor>("plugins_install_local_file", { filePath, kind }),
    pluginsUninstallAll: () => invoke<void>("plugins_uninstall_all"),
    pluginsUpdateAll: () => invoke<PluginDescriptor[]>("plugins_update_all"),
    pluginsPlaybackLogsList: () => invoke<Record<string, unknown>[]>("plugins_playback_logs_list"),
    pluginsPlaybackLogsClear: () => invoke<void>("plugins_playback_logs_clear"),
    localScanPaths: (dirs: string[]) => invoke<MediaTrack[]>("local_scan_paths", { dirs }),
    localReadTrack: (filePath: string) => invoke<MediaTrack | null>("local_read_track", { filePath }),
    localReadLyric: (filePath: string) =>
        invoke<{ rawLrc: string; translation?: string; format?: string } | null>("local_read_lyric", { filePath }),

    downloadFile: (request: {
        taskId: string;
        url: string;
        headers?: Record<string, string>;
        userAgent?: string;
        filePath: string;
    }) => invoke<string>("download_file", { request }),
    downloadAbort: (taskId: string) => invoke<boolean>("download_abort", { taskId }),
    downloadProbeSize: (url: string, headers?: Record<string, string>, userAgent?: string) =>
        invoke<number | null>("download_probe_size", { url, headers, userAgent }),
    downloadFetchCover: (url: string) =>
        invoke<{ dataBase64: string; mimeType: string }>("download_fetch_cover", { url }),
    downloadPostprocess: (payload: Record<string, unknown>) =>
        invoke<void>("download_postprocess", { payload }),
    downloadOverwriteLyric: (filePath: string, lyricContent: string) =>
        invoke<void>("download_overwrite_lyric", { filePath, lyricContent }),
    downloadTranscode: (
        filePath: string,
        options: { mode: "off" | "auto"; mp3Bitrate: "192k" | "256k" | "320k" | "v0"; deleteSource: boolean },
    ) =>
        invoke<{
            filePath: string;
            transcoded: boolean;
            codecName?: string | null;
            format?: "mp3" | "flac";
            error?: string;
        }>("download_transcode", { filePath, options }),

    themepackList: () => invoke<Record<string, unknown>[]>("themepack_list"),
    themepackReadContents: (themePath: string) =>
        invoke<{ rawCss: string; iframeHtml: string | null }>("themepack_read_contents", { themePath }),
    themepackInstallLocal: (archivePath: string) =>
        invoke<Record<string, unknown>>("themepack_install_local", { archivePath }),
    themepackInstallRemote: (remoteUrl: string) =>
        invoke<Record<string, unknown>>("themepack_install_remote", { remoteUrl }),
    themepackUninstall: (themePath: string) =>
        invoke<void>("themepack_uninstall", { themePath }),

    webdavBackup: (connection: { url: string; username: string; password: string }, data: string) =>
        invoke<void>("webdav_backup", { connection, data }),
    webdavRestore: (connection: { url: string; username: string; password: string }) =>
        invoke<string | null>("webdav_restore", { connection }),

    shortcutRegister: (key: string, keys: string[]) =>
        invoke<void>("shortcut_register", { key, keys }),
    shortcutUnregister: (key: string) =>
        invoke<void>("shortcut_unregister", { key }),

    smtcUpdate: (payload: {
        title?: string;
        artist?: string;
        album?: string;
        platform?: string;
        coverUrl?: string;
        localPath?: string;
        duration?: number;
        state?: string;
        progress?: number;
        volume?: number;
        repeatMode?: string;
        lyricText?: string;
    }) => invoke<void>("smtc_update", { payload }),

    windowSetMaterial: (enabled: boolean, scheme?: "light" | "dark") =>
        invoke<boolean>("window_set_material", { enabled, scheme }),

    watcherSetup: (dirs: string[]) => invoke<void>("watcher_setup", { dirs }),
    watcherChangePaths: (addPaths: string[], removePaths: string[]) =>
        invoke<void>("watcher_change_paths", { addPaths, removePaths }),
    watcherClose: () => invoke<void>("watcher_close"),

    dlnaDiscover: () =>
        invoke<Array<{ id: string; name: string; address: string; volumeSupported: boolean }>>("dlna_discover"),
    dlnaCommand: (command: Record<string, unknown>) =>
        invoke<{ state: string; currentTime: number; duration: number } | null>("dlna_command", { command }),

    appCacheSize: () => invoke<number>("app_cache_size"),
    appClearCache: () => invoke<void>("app_clear_cache"),
    appCheckUpdate: () =>
        invoke<{
            version: string;
            update?: {
                version: string;
                changeLog: string[];
                download: string[];
            };
        }>("app_check_update"),

    proxyRegisterQmc2: (url: string, ekey: string, headers?: Record<string, string>) =>
        invoke<string>("proxy_register_qmc2", { url, ekey, headers }),
    proxyRegisterCenc: (url: string, cek: string, headers?: Record<string, string>) =>
        invoke<string>("proxy_register_cenc", { url, cek, headers }),

    migrationGetPendingRendererData: (force?: boolean) =>
        invoke<{
            localStorage: Record<string, string>;
            musicSheetDb: {
                sheets: Record<string, unknown>[];
                musicStore: Record<string, unknown>[];
                sheetMusic: Record<string, unknown>[];
                localMusicStore: Record<string, unknown>[];
            };
            userPreferenceDb: Array<{ key: string; value: unknown }>;
            listeningStatisticsDb: {
                meta: Record<string, unknown>[];
                entries: Record<string, unknown>[];
            };
        } | null>("migration_get_pending_renderer_data", { force }),
    migrationMarkRendererDone: () => invoke<void>("migration_mark_renderer_done"),
    migrationStatus: () =>
        invoke<{
            legacyDir?: string | null;
            hostMigrated: boolean;
            rendererMigrated: boolean;
            configKeysImported: number;
            pluginsImported: number;
            pluginStoragesCopied: number;
            themepacksCopied: number;
            playbackLogsImported: number;
        }>("migration_status"),

    onDownloadProgress: (
        cb: (payload: {
            taskId: string;
            state: string;
            downloaded?: number;
            total?: number;
            msg?: string;
            filePath?: string;
        }) => void,
    ): Promise<UnlistenFn> =>
        listen(HOST_EVENTS.downloadProgress, (event) => cb(event.payload as never)),
    onPlaybackLog: (cb: (entry: Record<string, unknown>) => void): Promise<UnlistenFn> =>
        listen<Record<string, unknown>>(HOST_EVENTS.playbackLog, (event) => cb(event.payload)),
    onLocalWatcherAdd: (cb: (tracks: MediaTrack[]) => void): Promise<UnlistenFn> =>
        listen<MediaTrack[]>(HOST_EVENTS.localWatcherAdd, (event) => cb(event.payload)),
    onLocalWatcherRemove: (cb: (paths: string[]) => void): Promise<UnlistenFn> =>
        listen<string[]>(HOST_EVENTS.localWatcherRemove, (event) => cb(event.payload)),

    onPluginsUpdated: (cb: (plugins: PluginDescriptor[]) => void): Promise<UnlistenFn> =>
        listen<PluginDescriptor[]>(HOST_EVENTS.pluginsUpdated, (event) => cb(event.payload)),
    onPlaybackSnapshot: (cb: (snapshot: PlaybackSnapshot) => void): Promise<UnlistenFn> =>
        listen<PlaybackSnapshot>(HOST_EVENTS.playbackSnapshot, (event) => cb(event.payload)),
    onNowPlaying: (cb: (state: NowPlayingState) => void): Promise<UnlistenFn> =>
        listen<NowPlayingState>(HOST_EVENTS.nowPlaying, (event) => cb(event.payload)),
    onConfigUpdated: (cb: (patch: { key: string; value: unknown }) => void): Promise<UnlistenFn> =>
        listen<{ key: string; value: unknown }>(HOST_EVENTS.configUpdated, (event) => cb(event.payload)),
    onLibraryUpdated: (cb: (payload: Record<string, unknown>) => void): Promise<UnlistenFn> =>
        listen<Record<string, unknown>>(HOST_EVENTS.libraryUpdated, (event) => cb(event.payload)),
    onOpenFile: (cb: (payload: { path: string }) => void): Promise<UnlistenFn> =>
        listen<{ path: string }>(HOST_EVENTS.openFile, (event) => cb(event.payload)),
};
