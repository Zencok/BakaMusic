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
    [key: string]: unknown;
}

export interface PluginDescriptor {
    id: string;
    manifest: PluginManifest;
    protocolVersion: number;
    runtime: string;
}

export interface SearchRequest {
    pluginId: string;
    query: string;
    kind: SearchKind;
    cursor?: string | null;
    limit?: number;
    context?: Record<string, unknown>;
}

export interface SearchPage<T = Record<string, unknown>> {
    items: T[];
    nextCursor: string | null;
    total?: number;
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
    configUpdated: "baka://config/updated",
} as const;

export const hostApi = {
    appInfo: () => invoke<AppInfo>("app_info"),
    configGetAll: () => invoke<Record<string, unknown>>("config_get_all"),
    configSet: (key: string, value: unknown) => invoke<void>("config_set", { key, value }),

    pluginsList: () => invoke<PluginDescriptor[]>("plugins_list"),
    pluginsInspect: (code: string, settings?: Record<string, unknown>) =>
        invoke<PluginDescriptor>("plugins_inspect", { code, settings }),
    pluginsInstall: (input: { code: string; sourceUrl?: string; settings?: Record<string, unknown> }) =>
        invoke<PluginDescriptor>("plugins_install", { input }),
    pluginsUninstall: (pluginId: string) => invoke<void>("plugins_uninstall", { pluginId }),
    pluginsInvoke: <T = unknown>(pluginId: string, capability: string, request: Record<string, unknown>) =>
        invoke<T>("plugins_invoke", { pluginId, capability, request }),
    pluginsSearch: (request: SearchRequest) => invoke<SearchPage>("plugins_search", { request }),

    playbackCapabilities: () => invoke<PlaybackCapabilities>("playback_capabilities"),
    playbackSnapshot: () => invoke<PlaybackSnapshot>("playback_snapshot"),
    playbackDevices: () => invoke<AudioOutputDevice[]>("playback_devices"),
    playbackCommand: (command: PlaybackCommand) => invoke<PlaybackSnapshot>("playback_command", { command }),

    windowToggle: (label: "main" | "lyrics" | "minimode") => invoke<boolean>("window_toggle", { label }),
    setLyricsClickThrough: (ignore: boolean) => invoke<void>("window_set_lyrics_click_through", { ignore }),

    onPluginsUpdated: (cb: (plugins: PluginDescriptor[]) => void): Promise<UnlistenFn> =>
        listen<PluginDescriptor[]>(HOST_EVENTS.pluginsUpdated, (event) => cb(event.payload)),
    onPlaybackSnapshot: (cb: (snapshot: PlaybackSnapshot) => void): Promise<UnlistenFn> =>
        listen<PlaybackSnapshot>(HOST_EVENTS.playbackSnapshot, (event) => cb(event.payload)),
    onConfigUpdated: (cb: (patch: { key: string; value: unknown }) => void): Promise<UnlistenFn> =>
        listen<{ key: string; value: unknown }>(HOST_EVENTS.configUpdated, (event) => cb(event.payload)),
};
