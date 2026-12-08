import { convertFileSrc } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import {
    LogicalPosition,
    LogicalSize,
    availableMonitors,
    getCurrentWindow,
} from "@tauri-apps/api/window";
import { DownloadState, localPluginHash, PlayerState } from "@/common/constant";
import { hostApi, normalizeHostError, type PluginDescriptor } from "@/host-api";
import type { IAppConfig } from "@/types/app-config";
import type { IAppConfigUpdate } from "@shared/app-config/config-utils";
import defaultAppConfig from "@shared/app-config/default-app-config";
import type { DlnaBridge } from "@shared/dlna/common";
import type { IGlobalContext } from "@shared/global-context/type";
import type { IChangeLangData } from "@shared/i18n/type";
import type { IAppState, ICommand } from "@shared/message-bus/type";
import type {
    INativePlaybackCapabilities,
    INativePlaybackSnapshot,
    NativePlaybackCommand,
} from "@shared/native-playback/common";
import type { PluginInvocationResult } from "@shared/plugin-manager/rpc";
import { createBuiltinDefaultThemePack } from "@shared/themepack/default-theme";
import enUS from "../../res/lang/en-US.json";
import zhCN from "../../res/lang/zh-CN.json";
import zhTW from "../../res/lang/zh-TW.json";

export type WindowLabel = "main" | "lyrics" | "minimode";

function isTauriRuntime(): boolean {
    return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function safeListen<T>(
    event: string,
    handler: (payload: T) => void,
): void {
    if (!isTauriRuntime()) return;
    try {
        void listen<T>(event, (evt) => handler(evt.payload)).catch(() => undefined);
    } catch {
        // ignore outside Tauri
    }
}

function safeEmit(event: string, payload?: unknown): Promise<void> {
    if (!isTauriRuntime()) return Promise.resolve();
    try {
        return emit(event, payload).catch(() => undefined);
    } catch {
        return Promise.resolve();
    }
}

const BUS_STATE_EVENT = "baka://bus/state";
const BUS_COMMAND_EVENT = "baka://bus/command";
const I18N_CHANGED_EVENT = "baka://i18n/changed";

const LANG_BUNDLES: Record<string, Record<string, unknown>> = {
    "zh-CN": zhCN as Record<string, unknown>,
    "zh-TW": zhTW as Record<string, unknown>,
    "en-US": enUS as Record<string, unknown>,
};

function resolveLangKey(configured?: string | null): string {
    if (configured && configured !== "system" && configured in LANG_BUNDLES) {
        return configured;
    }
    const nav = (typeof navigator !== "undefined" ? navigator.language : "zh-CN").toLowerCase();
    if (nav.startsWith("zh-tw") || nav.startsWith("zh-hk") || nav.startsWith("zh-hant")) {
        return "zh-TW";
    }
    if (nav.startsWith("en")) {
        return "en-US";
    }
    return "zh-CN";
}

function mapPlatform(os: string): NodeJS.Platform {
    if (os === "windows") return "win32";
    if (os === "macos") return "darwin";
    return "linux";
}

function descriptorToDelegate(desc: PluginDescriptor): IPlugin.IPluginDelegate {
    const manifest = (desc.manifest ?? {}) as Record<string, unknown>;
    return {
        ...(manifest as unknown as IPlugin.Manifest),
        apiVersion: 2,
        id: desc.id,
        kind: (manifest.kind === "resolver" ? "resolver" : "provider"),
        name: typeof manifest.name === "string" ? manifest.name : desc.id,
        author: typeof manifest.author === "string" ? manifest.author : "",
        version: typeof manifest.version === "string" ? manifest.version : "0.0.0",
        capabilities: Array.isArray(manifest.capabilities)
            ? (manifest.capabilities as IPlugin.Capability[])
            : [],
        platform: desc.id,
        hash: desc.id,
        path: desc.id,
    };
}

function stampEntity(value: unknown, providerId: string): unknown {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
        return value;
    }
    const obj = value as Record<string, unknown>;
    if ("id" in obj || "title" in obj || "name" in obj) {
        return {
            ...obj,
            platform: typeof obj.platform === "string" && obj.platform ? obj.platform : providerId,
            $pluginDelegateHash: providerId,
            $pluginDelegateId: providerId,
        };
    }
    return obj;
}

function normalizePluginResult(capability: string, providerId: string, raw: unknown): unknown {
    if (raw === null || raw === undefined || typeof raw !== "object") {
        return raw;
    }
    if (Array.isArray(raw)) {
        return raw.map((item) => stampEntity(item, providerId));
    }
    const record = raw as Record<string, unknown>;
    if (
        capability === "entities.get"
        || capability === "collections.get"
        || capability === "links.resolve"
    ) {
        return stampEntity(record, providerId);
    }
    if (capability === "recognition.identify" && Array.isArray(record.candidates)) {
        return {
            ...record,
            candidates: record.candidates.map((item) => stampEntity(item, providerId)),
        };
    }
    if (Array.isArray(record.items)) {
        const next: Record<string, unknown> = {
            ...record,
            items: record.items.map((item) => stampEntity(item, providerId)),
        };
        if (record.entity && typeof record.entity === "object") {
            next.entity = stampEntity(record.entity, providerId);
        }
        if (record.sheetItem && typeof record.sheetItem === "object") {
            next.sheetItem = stampEntity(record.sheetItem, providerId);
        }
        return next;
    }
    return record;
}

function setupFramelessWindowDrag(windowLabel: WindowLabel) {
    if (typeof document === "undefined" || windowLabel === "lyrics") {
        // Lyrics window manages its own pointer drag, edge resize, and work-area snapping.
        return;
    }
    const interactiveSelector = [
        "button",
        "a",
        "input",
        "textarea",
        "select",
        "option",
        "label",
        "[role=\"button\"]",
        "[role=\"menuitem\"]",
        "[role=\"slider\"]",
        "[contenteditable=\"true\"]",
        ".rc-slider",
        ".no-drag",
        ".header-search",
        ".header-navigator",
        ".right-part",
    ].join(",");

    const dragContainerSelector = windowLabel === "main"
        ? ".header-container"
        : ".minimode-container";

    document.addEventListener("mousedown", (event) => {
        if (event.button !== 0 || event.detail !== 1) {
            return;
        }
        const target = event.target as HTMLElement | null;
        if (!target) {
            return;
        }
        if (!target.closest(dragContainerSelector)) {
            return;
        }
        if (target.closest(interactiveSelector)) {
            return;
        }
        if (isTauriRuntime()) {
            void getCurrentWindow().startDragging().catch(() => undefined);
        }
    });

    if (windowLabel === "main") {
        document.addEventListener("dblclick", (event) => {
            const target = event.target as HTMLElement | null;
            if (!target) {
                return;
            }
            if (!target.closest(".header-container") || target.closest(interactiveSelector)) {
                return;
            }
            if (isTauriRuntime()) {
                void getCurrentWindow().toggleMaximize().catch(() => undefined);
            }
        });
    }
}

let installed = false;

export function installTauriBridge(windowLabel: WindowLabel): void {
    if (installed) {
        return;
    }
    installed = true;

    const w = window as unknown as Record<string, unknown>;

    // -----------------------------------------------------------------------
    // 1. @shared/global-context
    // -----------------------------------------------------------------------
    const initialPlatform: NodeJS.Platform = typeof navigator !== "undefined"
        ? (/mac/i.test(navigator.userAgent)
            ? "darwin"
            : /linux/i.test(navigator.userAgent)
                ? "linux"
                : "win32")
        : "win32";
    const globalContext: IGlobalContext = {
        appVersion: "2.0.0-alpha.1",
        platform: initialPlatform,
        appPath: {
            userData: "",
            temp: "",
            downloads: "",
            res: "",
        },
    };
    if (isTauriRuntime()) {
        void Promise.all([
            hostApi.appInfo().catch(() => null),
            hostApi.appPaths().catch(() => null),
        ]).then(([info, paths]) => {
            if (info) {
                globalContext.appVersion = info.version;
                globalContext.platform = mapPlatform(info.platform);
            }
            if (paths) {
                globalContext.appPath = {
                    userData: paths.userData,
                    temp: paths.temp,
                    downloads: paths.downloads,
                    res: paths.res,
                };
            }
        });
    }

    w["@shared/global-context"] = {
        getGlobalContext: () => globalContext,
    };

    // -----------------------------------------------------------------------
    // 2. @shared/app-config
    // -----------------------------------------------------------------------
    const configListeners = new Set<(update: IAppConfigUpdate) => void>();
    let cachedConfig: IAppConfig = { ...defaultAppConfig };
    let initialConfigPromise: Promise<Record<string, unknown>> | null = null;
    const fetchInitialConfigOnce = (): Promise<Record<string, unknown>> => {
        if (!isTauriRuntime()) {
            return Promise.resolve({});
        }
        if (!initialConfigPromise) {
            initialConfigPromise = hostApi.configGetAll().catch(() => ({}));
        }
        return initialConfigPromise;
    };

    if (isTauriRuntime()) {
        try {
            void hostApi.onConfigUpdated(({ key, value }) => {
                const patch = { [key]: value } as IAppConfig;
                cachedConfig = { ...cachedConfig, ...patch };
                for (const cb of configListeners) {
                    try {
                        cb({ patch, config: cachedConfig });
                    } catch {
                        // ignore listener error
                    }
                }
            }).catch(() => undefined);
        } catch {
            // ignore outside Tauri
        }
    }

    w["@shared/app-config"] = {
        async syncConfig(): Promise<IAppConfig> {
            if (isTauriRuntime()) {
                try {
                    const stored = await fetchInitialConfigOnce();
                    cachedConfig = { ...defaultAppConfig, ...(stored as IAppConfig) };
                } catch {
                    cachedConfig = { ...defaultAppConfig };
                }
            }
            return { ...cachedConfig };
        },
        async setConfig(patch: IAppConfig): Promise<boolean> {
            const entries = Object.entries(patch as Record<string, unknown>);
            cachedConfig = { ...cachedConfig, ...patch };
            if (isTauriRuntime()) {
                for (const [key, value] of entries) {
                    await hostApi.configSet(key, value);
                }
            }
            for (const cb of configListeners) {
                try {
                    cb({ patch, config: cachedConfig });
                } catch {
                    // ignore
                }
            }
            return true;
        },
        async migrateLocalWatchDirectories(directories: string[]): Promise<string[]> {
            const cleaned = Array.from(new Set(directories.filter(Boolean)));
            if (isTauriRuntime()) {
                await hostApi.configSet("localMusic.watchDir", cleaned);
            }
            return cleaned;
        },
        onConfigUpdate(callback: (update: IAppConfigUpdate) => void): void {
            configListeners.add(callback);
        },
        reset(): void {
            cachedConfig = { ...defaultAppConfig };
            if (isTauriRuntime()) {
                void Promise.all(
                    Object.entries(defaultAppConfig as Record<string, unknown>).map(([k, v]) =>
                        hostApi.configSet(k, v).catch(() => undefined),
                    ),
                );
            }
            for (const cb of configListeners) {
                try {
                    cb({ patch: defaultAppConfig, config: cachedConfig, replace: true });
                } catch {
                    // ignore
                }
            }
        },
    };

    // -----------------------------------------------------------------------
    // 3. @shared/i18n
    // -----------------------------------------------------------------------
    const langListeners = new Set<(data: IChangeLangData) => void>();
    safeListen<IChangeLangData>(I18N_CHANGED_EVENT, (payload) => {
        for (const cb of langListeners) {
            try {
                cb(payload);
            } catch {
                // ignore
            }
        }
    });

    w["@shared/i18n"] = {
        async setupLang() {
            let configured = cachedConfig["normal.language"];
            if (isTauriRuntime()) {
                try {
                    const all = await fetchInitialConfigOnce();
                    if (typeof all["normal.language"] === "string") {
                        configured = all["normal.language"];
                    }
                } catch {
                    // ignore
                }
            }
            const lang = resolveLangKey(configured);
            return {
                allLangs: Object.keys(LANG_BUNDLES),
                lang,
                content: LANG_BUNDLES[lang] ?? LANG_BUNDLES["zh-CN"],
            };
        },
        async changeLang(requestedLang: string) {
            const lang = resolveLangKey(requestedLang);
            const payload: IChangeLangData = {
                lang,
                content: LANG_BUNDLES[lang] ?? LANG_BUNDLES["zh-CN"],
            };
            if (isTauriRuntime()) {
                await hostApi.configSet("normal.language", requestedLang).catch(() => undefined);
            }
            await safeEmit(I18N_CHANGED_EVENT, payload);
            return payload;
        },
        onLanguageChanged(callback: (data: IChangeLangData) => void) {
            langListeners.add(callback);
            return () => {
                langListeners.delete(callback);
            };
        },
    };

    // -----------------------------------------------------------------------
    // 4. @shared/plugin-manager
    // -----------------------------------------------------------------------
    const pluginUpdatedListeners = new Set<(plugins: IPlugin.IPluginDelegate[]) => void>();
    const registryUpdatedListeners = new Set<(state: IPlugin.RegistryState) => void>();
    const playbackLogListeners = new Set<(entry: unknown) => void>();

    const emitPluginsAndRegistry = async () => {
        if (windowLabel !== "main" || !isTauriRuntime()) {
            return;
        }
        const [descriptors, bindings] = await Promise.all([
            hostApi.pluginsList().catch(() => [] as PluginDescriptor[]),
            hostApi.pluginsListBindings().catch(() => []),
        ]);
        const delegates = descriptors.map(descriptorToDelegate);
        const registryState: IPlugin.RegistryState = {
            retiredPlugins: [],
            resolverBindings: bindings,
        };
        for (const cb of pluginUpdatedListeners) {
            try {
                cb(delegates);
            } catch {
                // ignore
            }
        }
        for (const cb of registryUpdatedListeners) {
            try {
                cb(registryState);
            } catch {
                // ignore
            }
        }
    };

    if (windowLabel === "main" && isTauriRuntime()) {
        try {
            void hostApi.onPlaybackLog((entry) => {
                for (const cb of playbackLogListeners) {
                    try {
                        cb(entry);
                    } catch {
                        // ignore
                    }
                }
            }).catch(() => undefined);
            void hostApi.onPluginsUpdated((descriptors) => {
                const delegates = descriptors.map(descriptorToDelegate);
                for (const cb of pluginUpdatedListeners) {
                    try {
                        cb(delegates);
                    } catch {
                        // ignore
                    }
                }
                void hostApi.pluginsListBindings().then((bindings) => {
                    const registryState: IPlugin.RegistryState = {
                        retiredPlugins: [],
                        resolverBindings: bindings,
                    };
                    for (const cb of registryUpdatedListeners) {
                        try {
                            cb(registryState);
                        } catch {
                            // ignore
                        }
                    }
                }).catch(() => undefined);
            }).catch(() => undefined);
        } catch {
            // ignore outside Tauri
        }
    }

    w["@shared/plugin-manager"] = {
        onPluginUpdated(callback: (plugins: IPlugin.IPluginDelegate[]) => void) {
            pluginUpdatedListeners.add(callback);
        },
        onRegistryUpdated(callback: (state: IPlugin.RegistryState) => void) {
            registryUpdatedListeners.add(callback);
        },
        onPlaybackLogAppended(callback: (entry: unknown) => void) {
            playbackLogListeners.add(callback);
            return () => {
                playbackLogListeners.delete(callback);
            };
        },
        async invoke(
            delegate: { id?: string | number; platform?: string; hash?: string },
            capability: IPlugin.Capability,
            request: Record<string, unknown>,
        ): Promise<PluginInvocationResult<unknown>> {
            const providerId = String(delegate?.id ?? delegate?.platform ?? delegate?.hash ?? "").trim();
            if (!providerId) {
                return { ok: false, error: { code: "invalid_plugin", message: "Missing plugin identifier" } };
            }
            try {
                if (providerId === localPluginHash) {
                    if (capability === "links.resolve") {
                        const targetPath = String(request?.url ?? "");
                        if (request?.kind === "sheet") {
                            const items = await hostApi.localScanPaths([targetPath]);
                            return { ok: true, value: items.map((t) => normalizeLocalTrack(t as Record<string, unknown>)) };
                        }
                        const probed = await hostApi.localReadTrack(targetPath).catch(() => null);
                        if (probed) {
                            return { ok: true, value: normalizeLocalTrack(probed as Record<string, unknown>) };
                        }
                        return { ok: true, value: null };
                    }
                    if (capability === "media.resolve") {
                        const entity = request?.entity as Record<string, unknown> | undefined;
                        const localPath = String(entity?.$$localPath ?? entity?.localPath ?? entity?.id ?? "");
                        return { ok: true, value: localPath ? { url: localPath } : null };
                    }
                    if (capability === "lyrics.get") {
                        const entity = request?.entity as Record<string, unknown> | undefined;
                        const localPath = String(entity?.$$localPath ?? entity?.localPath ?? entity?.id ?? "");
                        if (!localPath) {
                            return { ok: true, value: null };
                        }
                        const lyric = await hostApi.localReadLyric(localPath).catch(() => null);
                        return { ok: true, value: lyric };
                    }
                    return { ok: true, value: null };
                }

                if (capability === "media.resolve") {
                    const entity = (request?.entity ?? {}) as Record<string, unknown>;
                    const quality = typeof request?.quality === "string" && request.quality
                        ? request.quality
                        : "standard";
                    const resolved = await hostApi.pluginsResolveMedia(
                        providerId,
                        entity as Parameters<typeof hostApi.pluginsResolveMedia>[1],
                        quality,
                    );
                    return { ok: true, value: resolved };
                }

                const result = await hostApi.pluginsInvoke(providerId, capability, request ?? {});
                return {
                    ok: true,
                    value: normalizePluginResult(capability, providerId, result),
                };
            } catch (error) {
                const normalized = normalizeHostError(error);
                return {
                    ok: false,
                    error: {
                        code: normalized.code,
                        message: normalized.message,
                    },
                };
            }
        },
        async reloadPlugins() {
            await emitPluginsAndRegistry();
        },
        async beginRetiredMigration(id: string, targetId: string) {
            return { id, targetId, aliases: {} };
        },
        async completeRetiredMigration() {
            return;
        },
        async removeRetiredPlugin() {
            return;
        },
        async beginInstalledMigration(id: string, targetId: string) {
            if (!id || !targetId || id === targetId) {
                throw new Error("migration_identity_unavailable: Select a different enabled provider");
            }
            const installed = await hostApi.pluginsList();
            const source = installed.find((p) => p.id === id);
            const target = installed.find((p) => p.id === targetId);
            const sourceId = (source?.manifest as Record<string, unknown> | undefined)?.sourceId;
            const targetSourceId = (target?.manifest as Record<string, unknown> | undefined)?.sourceId;
            const sourceKind = (source?.manifest as Record<string, unknown> | undefined)?.kind;
            const targetKind = (target?.manifest as Record<string, unknown> | undefined)?.kind;
            const targetDisabled = Boolean((cachedConfig["private.pluginMeta"] as Record<string, { disabled?: boolean }> | undefined)?.[targetId]?.disabled);
            if (
                sourceKind !== "provider"
                || targetKind !== "provider"
                || targetDisabled
                || typeof sourceId !== "string"
                || !sourceId
                || sourceId !== targetSourceId
            ) {
                throw new Error("migration_identity_unavailable: Select an enabled provider with the same source identity");
            }
            return { id, targetId, aliases: { [id]: targetId } };
        },
        async completeInstalledMigration() {
            return;
        },
        async uninstallPlugin(id: string) {
            await hostApi.pluginsUninstall(id);
            await emitPluginsAndRegistry();
        },
        async uninstallAllPlugins() {
            await hostApi.pluginsUninstallAll();
            await emitPluginsAndRegistry();
        },
        async updateAllPlugins() {
            await hostApi.pluginsUpdateAll();
            await emitPluginsAndRegistry();
        },
        async installPluginFromRemote(url: string, options?: IPlugin.ImportOptions) {
            await hostApi.pluginsInstallRemote(url, options?.kind);
            await emitPluginsAndRegistry();
        },
        async installPluginFromLocal(filePath: string, options?: IPlugin.ImportOptions) {
            await hostApi.pluginsInstallLocalFile(filePath, options?.kind);
            await emitPluginsAndRegistry();
        },
        async setResolverBinding(providerId: string, resolverId: string | null) {
            await hostApi.pluginsSetBinding(providerId, resolverId);
            await emitPluginsAndRegistry();
        },
        async loadPlaybackLogs() {
            if (!isTauriRuntime()) return [];
            return hostApi.pluginsPlaybackLogsList().catch(() => []);
        },
        async clearPlaybackLogs() {
            if (!isTauriRuntime()) return;
            await hostApi.pluginsPlaybackLogsClear().catch(() => undefined);
        },
    };

    // -----------------------------------------------------------------------
    // 5. @shared/native-playback
    // -----------------------------------------------------------------------
    const snapshotListeners = new Set<(snapshot: INativePlaybackSnapshot) => void>();
    if (isTauriRuntime()) {
        try {
            void hostApi.onPlaybackSnapshot((snap) => {
                const mapped: INativePlaybackSnapshot = {
                    sourceId: snap.sourceId,
                    state: snap.state,
                    currentTime: snap.currentTime,
                    duration: snap.duration,
                    volume: snap.volume,
                    speed: snap.speed,
                    ended: snap.ended,
                    error: snap.error,
                    errorKind: snap.errorKind,
                    audioDeviceRemoved: snap.audioDeviceRemoved,
                    audioDeviceAdded: snap.audioDeviceAdded,
                };
                for (const cb of snapshotListeners) {
                    try {
                        cb(mapped);
                    } catch {
                        // ignore
                    }
                }
            }).catch(() => undefined);
        } catch {
            // ignore outside Tauri
        }
    }

    w["@shared/native-playback"] = {
        async getCapabilities(): Promise<INativePlaybackCapabilities> {
            if (!isTauriRuntime()) {
                return { available: false, engine: "libmpv", decoders: [] };
            }
            try {
                const caps = await hostApi.playbackCapabilities();
                return {
                    available: caps.available,
                    engine: "libmpv",
                    systemMediaControls: true,
                    systemMediaControlsActive: true,
                    version: caps.version ?? undefined,
                    decoders: caps.decoders,
                };
            } catch {
                return { available: false, engine: "libmpv", decoders: [] };
            }
        },
        async listAudioDevices() {
            if (!isTauriRuntime()) {
                return [{ id: "auto", description: "Default Output" }];
            }
            try {
                const devices = await hostApi.playbackDevices();
                return devices.map((d) => ({ id: d.id, description: d.description }));
            } catch {
                return [{ id: "auto", description: "Default Output" }];
            }
        },
        async command(value: NativePlaybackCommand): Promise<void> {
            if (!isTauriRuntime()) return;
            await hostApi.playbackCommand(value);
        },
        onSnapshot(callback: (snapshot: INativePlaybackSnapshot) => void) {
            snapshotListeners.add(callback);
            return () => {
                snapshotListeners.delete(callback);
            };
        },
        prepareVideoOverlay: async () => undefined,
        openVideo: async () => undefined,
        updateVideoSources: async () => undefined,
        selectVideoSource: async () => undefined,
        videoCommand: async () => undefined,
        updateVideoSurface: async () => undefined,
        closeVideo: async () => undefined,
        onVideoEvent: () => () => undefined,
        onVideoFrame: () => () => undefined,
        acknowledgeVideoFrame: () => undefined,
    };

    // -----------------------------------------------------------------------
    // 6. @shared/utils
    // -----------------------------------------------------------------------
    const fullScreenListeners = new Set<(isFullScreen: boolean) => void>();
    const f11Listeners = new Set<() => void>();
    let lastFullScreenState = false;

    if (windowLabel === "main" && typeof window !== "undefined") {
        window.addEventListener("keydown", (evt) => {
            if (evt.key === "F11") {
                evt.preventDefault();
                for (const cb of f11Listeners) {
                    try {
                        cb();
                    } catch {
                        // ignore
                    }
                }
            }
        });
        window.addEventListener("resize", () => {
            if (!isTauriRuntime()) return;
            void getCurrentWindow().isFullscreen().then((fs) => {
                if (fs !== lastFullScreenState) {
                    lastFullScreenState = fs;
                    for (const cb of fullScreenListeners) {
                        try {
                            cb(fs);
                        } catch {
                            // ignore
                        }
                    }
                }
            }).catch(() => undefined);
        });
    }

    let latestUpdateInfo: {
        version: string;
        update?: { version: string; changeLog: string[]; download: string[] };
    } | null = null;
    let downloadedInstallerPath: string | null = null;
    const updateProgressListeners = new Set<(progress: { downloaded: number; total: number }) => void>();
    const UPDATE_TASK_ID = "__app_self_update__";

    const pickInstallerUrl = (urls: string[]): string | null => {
        if (!urls.length) return null;
        if (globalContext.platform === "win32") {
            return urls.find((u) => /\.exe($|\?)/i.test(u))
                ?? urls.find((u) => /\.msi($|\?)/i.test(u))
                ?? urls[0];
        }
        if (globalContext.platform === "darwin") {
            return urls.find((u) => /\.dmg($|\?)/i.test(u)) ?? urls[0];
        }
        return urls.find((u) => /\.AppImage($|\?)/i.test(u)) ?? urls[0];
    };

    const currentWin = () => getCurrentWindow();

    w["@shared/utils"] = {
        fs: {
            writeFile: (filePath: string, data: string) => hostApi.fsWriteText(filePath, data),
            readFile: (filePath: string) => hostApi.fsReadText(filePath),
            isFile: async (p: string) => (await hostApi.fsStat(p)).isFile,
            isFolder: async (p: string) => (await hostApi.fsStat(p)).isDir,
            rimraf: (p: string) => hostApi.fsRemove(p),
            trashFile: (p: string) => hostApi.fsTrash(p),
            addFileScheme: (filePath: string) => {
                if (!filePath) return "";
                if (/^(https?:|data:|blob:|asset:|file:)/i.test(filePath)) {
                    return filePath;
                }
                try {
                    return convertFileSrc(filePath);
                } catch {
                    return `file:///${filePath.replace(/\\/g, "/")}`;
                }
            },
            getPathForFile: (file: File) => (file as unknown as { path?: string }).path ?? "",
        },
        app: {
            exitApp: () => {
                void hostApi.appExit().catch(() => undefined);
            },
            getPath: async (pathName: string) => {
                const paths = await hostApi.appPaths();
                const map: Record<string, string> = {
                    home: paths.home,
                    appData: paths.userData,
                    userData: paths.userData,
                    sessionData: paths.userData,
                    temp: paths.temp,
                    desktop: paths.desktop,
                    documents: paths.documents,
                    downloads: paths.downloads,
                    music: paths.music,
                    pictures: paths.pictures,
                    videos: paths.videos,
                    logs: paths.logs,
                    crashDumps: paths.logs,
                };
                return map[pathName] ?? paths.userData;
            },
            checkUpdate: async () => {
                if (!isTauriRuntime()) {
                    return { version: globalContext.appVersion };
                }
                const info = await hostApi.appCheckUpdate().catch(() => ({ version: globalContext.appVersion }));
                latestUpdateInfo = info;
                return info;
            },
            downloadUpdate: async () => {
                if (!isTauriRuntime()) {
                    throw new Error("Update download requires desktop runtime");
                }
                const url = pickInstallerUrl(latestUpdateInfo?.update?.download ?? []);
                if (!url) {
                    throw new Error("No downloadable update package found");
                }
                const paths = await hostApi.appPaths();
                const ext = url.match(/\.(exe|msi|dmg|AppImage)(?=$|\?)/i)?.[1] ?? "exe";
                const ver = latestUpdateInfo?.update?.version ?? "latest";
                const sep = globalContext.platform === "win32" ? "\\" : "/";
                const targetPath = `${paths.temp}${sep}BakaMusic-Setup-${ver}.${ext}`;
                downloadedInstallerPath = null;
                try {
                    const finalPath = await hostApi.downloadFile({
                        taskId: UPDATE_TASK_ID,
                        url,
                        filePath: targetPath,
                    });
                    downloadedInstallerPath = finalPath;
                } catch (err) {
                    const normalized = normalizeHostError(err);
                    if (normalized.message.toLowerCase().includes("canceled")) {
                        throw new Error("Download cancelled");
                    }
                    throw new Error(normalized.message);
                }
            },
            onUpdateDownloadProgress: (callback: (progress: { downloaded: number; total: number }) => void) => {
                updateProgressListeners.add(callback);
                return () => {
                    updateProgressListeners.delete(callback);
                };
            },
            installUpdate: async () => {
                if (!downloadedInstallerPath) {
                    throw new Error("No downloaded installer available");
                }
                await hostApi.shellOpenPath(downloadedInstallerPath);
                await hostApi.appExit();
            },
            cancelUpdateDownload: () => {
                if (isTauriRuntime()) {
                    void hostApi.downloadAbort(UPDATE_TASK_ID).catch(() => undefined);
                }
            },
            clearCache: () => {
                if (isTauriRuntime()) {
                    void hostApi.appClearCache().catch(() => undefined);
                }
            },
            getCacheSize: async () => {
                if (!isTauriRuntime()) return 0;
                return hostApi.appCacheSize().catch(() => 0);
            },
        },
        appWindow: {
            minMainWindow: (skipTaskBar?: boolean) => {
                if (skipTaskBar) {
                    void hostApi.windowSetVisible("main", false).catch(() => undefined);
                } else {
                    void currentWin().minimize().catch(() => undefined);
                }
            },
            showMainWindow: () => {
                void hostApi.windowSetVisible("main", true).catch(() => undefined);
            },
            setLyricWindow: (enabled: boolean) => {
                void hostApi.windowSetVisible("lyrics", enabled).catch(() => undefined);
            },
            setMinimodeWindow: (enabled: boolean) => {
                void hostApi.windowSetVisible("minimode", enabled).catch(() => undefined);
            },
            getCurrentWindowBounds: async (): Promise<Electron.Rectangle> => {
                try {
                    const win = currentWin();
                    const [pos, size, scale] = await Promise.all([
                        win.outerPosition(),
                        win.outerSize(),
                        win.scaleFactor(),
                    ]);
                    const logicalPos = pos.toLogical(scale);
                    const logicalSize = size.toLogical(scale);
                    return {
                        x: Math.round(logicalPos.x),
                        y: Math.round(logicalPos.y),
                        width: Math.round(logicalSize.width),
                        height: Math.round(logicalSize.height),
                    };
                } catch {
                    return { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight };
                }
            },
            getAllWorkAreas: async (): Promise<Electron.Rectangle[]> => {
                try {
                    const monitors = await availableMonitors();
                    return monitors.map((m) => {
                        const scale = m.scaleFactor || 1;
                        return {
                            x: Math.round(m.workArea.position.x / scale),
                            y: Math.round(m.workArea.position.y / scale),
                            width: Math.round(m.workArea.size.width / scale),
                            height: Math.round(m.workArea.size.height / scale),
                        };
                    });
                } catch {
                    return [{ x: 0, y: 0, width: screen.availWidth, height: screen.availHeight }];
                }
            },
            ignoreMouseEvent: (ignore: boolean) => {
                if (windowLabel === "lyrics") {
                    void hostApi.setLyricsClickThrough(ignore).catch(() => undefined);
                } else {
                    void currentWin().setIgnoreCursorEvents(ignore).catch(() => undefined);
                }
            },
            setCurrentWindowBounds: (bounds: Electron.Rectangle) => {
                const win = currentWin();
                if (Number.isFinite(bounds.width) && Number.isFinite(bounds.height)) {
                    void win.setSize(new LogicalSize(bounds.width, bounds.height)).catch(() => undefined);
                }
                if (Number.isFinite(bounds.x) && Number.isFinite(bounds.y)) {
                    void win.setPosition(new LogicalPosition(bounds.x, bounds.y)).catch(() => undefined);
                }
            },
            toggleMainWindowVisible: () => {
                void hostApi.windowToggle("main").catch(() => undefined);
            },
            toggleMainWindowMaximize: () => {
                void currentWin().toggleMaximize().catch(() => undefined);
            },
            setMainWindowFullScreen: (enabled: boolean) => {
                void currentWin().setFullscreen(enabled).then(() => {
                    lastFullScreenState = enabled;
                    for (const cb of fullScreenListeners) cb(enabled);
                }).catch(() => undefined);
            },
            toggleMainWindowFullScreen: async () => {
                const win = currentWin();
                const next = !(await win.isFullscreen());
                await win.setFullscreen(next);
                lastFullScreenState = next;
                for (const cb of fullScreenListeners) cb(next);
                return next;
            },
            isMainWindowFullScreen: async () => {
                try {
                    return await currentWin().isFullscreen();
                } catch {
                    return false;
                }
            },
            onMainWindowFullScreenChanged: (callback: (isFullScreen: boolean) => void) => {
                fullScreenListeners.add(callback);
                return () => {
                    fullScreenListeners.delete(callback);
                };
            },
            onMainWindowF11: (callback: () => void) => {
                f11Listeners.add(callback);
                return () => {
                    f11Listeners.delete(callback);
                };
            },
        },
        shell: {
            openExternal: (url: string) => {
                void hostApi.shellOpenExternal(url).catch(() => undefined);
            },
            openPath: (p: string) => {
                void hostApi.shellOpenPath(p).catch(() => undefined);
            },
            showItemInFolder: (p: string) => hostApi.shellShowInFolder(p),
        },
        dialog: {
            showOpenDialog: async (options: Electron.OpenDialogOptions) => {
                const props = options?.properties ?? [];
                return hostApi.dialogOpen({
                    title: options?.title,
                    defaultPath: options?.defaultPath,
                    filters: options?.filters,
                    directory: props.includes("openDirectory"),
                    multiple: props.includes("multiSelections"),
                });
            },
            showSaveDialog: async (options: Electron.SaveDialogOptions) => {
                return hostApi.dialogSave({
                    title: options?.title,
                    defaultPath: options?.defaultPath,
                    filters: options?.filters,
                });
            },
        },
    };

    // -----------------------------------------------------------------------
    // 7. @shared/message-bus/main & @shared/message-bus/extension
    // -----------------------------------------------------------------------
    const commandHandlers = new Map<string, Set<(data: unknown, from: "main" | number) => void>>();
    const extensionStateListeners = new Set<(appState: IAppState, changed: IAppState) => void>();
    let sharedAppState: IAppState = {};

    const dispatchCommandLocal = (command: string, data: unknown, from: "main" | number) => {
        const handlers = commandHandlers.get(command);
        if (!handlers) return;
        for (const cb of handlers) {
            try {
                cb(data, from);
            } catch {
                // ignore
            }
        }
    };

    if (windowLabel === "main") {
        safeListen<{ command: string; data?: unknown; from?: string }>(BUS_COMMAND_EVENT, (payload) => {
            dispatchCommandLocal(payload.command, payload.data, 1);
        });
    } else {
        safeListen<IAppState>(BUS_STATE_EVENT, (payload) => {
            const changed = payload ?? {};
            sharedAppState = { ...sharedAppState, ...changed };
            for (const cb of extensionStateListeners) {
                try {
                    cb(sharedAppState, changed);
                } catch {
                    // ignore
                }
            }
        });
    }

    let lastSmtcTrackKey = "";
    let lastSmtcState = "";
    let lastSmtcProgressSync = 0;

    const mapPlayerStateForSmtc = (state?: PlayerState): string | undefined => {
        if (state === PlayerState.Playing) return "playing";
        if (state === PlayerState.Buffering) return "buffering";
        if (state === PlayerState.Paused) return "paused";
        if (state === PlayerState.None) return "none";
        return undefined;
    };

    w["@shared/message-bus/main"] = {
        syncAppState: (appState: IAppState) => {
            sharedAppState = { ...sharedAppState, ...appState };
            void safeEmit(BUS_STATE_EVENT, appState);

            if (isTauriRuntime()) {
                const payload: Parameters<typeof hostApi.smtcUpdate>[0] = {};
                let shouldSend = false;

                if ("musicItem" in appState && appState.musicItem) {
                    const item = appState.musicItem;
                    const key = `${item.platform}:${item.id}:${item.title ?? ""}:${item.artist ?? ""}`;
                    if (key !== lastSmtcTrackKey) {
                        lastSmtcTrackKey = key;
                        payload.title = item.title || "BakaMusic";
                        payload.artist = item.artist || "";
                        payload.album = item.album || "";
                        payload.platform = item.platform || "";
                        if (typeof item.artwork === "string" && /^https?:\/\//i.test(item.artwork)) {
                            payload.coverUrl = item.artwork;
                        }
                        const extItem = item as IMusic.IMusicItem & { $$localPath?: string; localPath?: string };
                        const localFile = extItem.$$localPath || extItem.localPath;
                        if (typeof localFile === "string" && localFile.trim().length > 0) {
                            payload.localPath = localFile;
                        }
                        if (typeof item.duration === "number" && Number.isFinite(item.duration) && item.duration > 0) {
                            payload.duration = item.duration;
                        }
                        shouldSend = true;
                    }
                }
                if ("repeatMode" in appState && typeof appState.repeatMode === "string") {
                    payload.repeatMode = appState.repeatMode;
                    shouldSend = true;
                }
                if ("lyricText" in appState && typeof appState.lyricText === "string") {
                    payload.lyricText = appState.lyricText;
                    shouldSend = true;
                }
                if ("duration" in appState && typeof appState.duration === "number" && Number.isFinite(appState.duration) && appState.duration > 0) {
                    payload.duration = appState.duration;
                }
                if ("playerState" in appState) {
                    const mapped = mapPlayerStateForSmtc(appState.playerState);
                    if (mapped && mapped !== lastSmtcState) {
                        lastSmtcState = mapped;
                        payload.state = mapped;
                        if (typeof sharedAppState.progress === "number") {
                            payload.progress = sharedAppState.progress;
                        }
                        shouldSend = true;
                    }
                }
                if ("progress" in appState && typeof appState.progress === "number" && lastSmtcState === "playing") {
                    const now = Date.now();
                    if (now - lastSmtcProgressSync >= 2000) {
                        lastSmtcProgressSync = now;
                        payload.state = lastSmtcState;
                        payload.progress = appState.progress;
                        shouldSend = true;
                    }
                }
                if (shouldSend) {
                    void hostApi.smtcUpdate(payload).catch(() => undefined);
                }
            }
        },
        onCommand: <K extends keyof ICommand>(
            command: K,
            cb: (data: ICommand[K], from: "main" | number) => void,
        ) => {
            const key = String(command);
            let set = commandHandlers.get(key);
            if (!set) {
                set = new Set();
                commandHandlers.set(key, set);
            }
            const wrapped = cb as (data: unknown, from: "main" | number) => void;
            set.add(wrapped);
            return () => {
                set?.delete(wrapped);
            };
        },
        sendCommand: <K extends keyof ICommand>(command: K, data?: ICommand[K]) => {
            dispatchCommandLocal(String(command), data, "main");
        },
    };

    w["@shared/message-bus/extension"] = {
        sendCommand: <K extends keyof ICommand>(command: K, data?: ICommand[K]) => {
            void safeEmit(BUS_COMMAND_EVENT, { command, data, from: windowLabel });
        },
        getAppState: () => sharedAppState,
        subscribeAppState: (_keys: (keyof IAppState)[]) => {
            void safeEmit(BUS_COMMAND_EVENT, { command: "SyncAppState", from: windowLabel });
        },
        onStateChange: (cb: (appState: IAppState, changed: IAppState) => void) => {
            extensionStateListeners.add(cb);
        },
        offStateChange: (cb: (appState: IAppState, changed: IAppState) => void) => {
            extensionStateListeners.delete(cb);
        },
    };

    // -----------------------------------------------------------------------
    // 8. @shared/themepack
    // -----------------------------------------------------------------------
    w["@shared/themepack"] = {
        initCurrentTheme: async (selection: string | null) => {
            if (!selection || !isTauriRuntime()) {
                return createBuiltinDefaultThemePack();
            }
            try {
                const packs = await hostApi.themepackList() as unknown as ICommon.IThemePack[];
                const matched = packs.find((p) => p?.path === selection || p?.hash === selection);
                return matched ?? createBuiltinDefaultThemePack();
            } catch {
                return createBuiltinDefaultThemePack();
            }
        },
        loadThemePacks: async () => {
            if (!isTauriRuntime()) return [];
            return (await hostApi.themepackList().catch(() => [])) as unknown as ICommon.IThemePack[];
        },
        readThemeContents: async (themeUrl: string) => {
            if (!isTauriRuntime()) return { rawCss: "", iframeHtml: null };
            return hostApi.themepackReadContents(themeUrl);
        },
        installThemePack: async (themePackPath: string) => {
            return (await hostApi.themepackInstallLocal(themePackPath)) as unknown as ICommon.IThemePack;
        },
        uninstallThemePack: async (themePack: ICommon.IThemePack) => {
            if (!isTauriRuntime() || !themePack?.path) return;
            await hostApi.themepackUninstall(themePack.path);
        },
        installRemoteThemePack: async (remoteUrl: string) => {
            return (await hostApi.themepackInstallRemote(remoteUrl)) as unknown as ICommon.IThemePack;
        },
        setWindowMaterial: async (enabled: boolean, scheme?: "light" | "dark") => {
            if (!isTauriRuntime()) return false;
            return hostApi.windowSetMaterial(enabled, scheme).catch(() => false);
        },
    };

    // -----------------------------------------------------------------------
    // 9. @shared/short-cut
    // -----------------------------------------------------------------------
    w["@shared/short-cut"] = {
        registerGlobalShortCut: (key: string, shortCut: string[]) => {
            if (!isTauriRuntime() || !shortCut?.length) return;
            void hostApi.shortcutRegister(key, shortCut).catch(() => undefined);
        },
        unregisterGlobalShortCut: (key: string) => {
            if (!isTauriRuntime()) return;
            void hostApi.shortcutUnregister(key).catch(() => undefined);
        },
    };

    if (windowLabel === "main" && isTauriRuntime()) {
        void fetchInitialConfigOnce().then((cfg) => {
            if (cfg["shortCut.enableGlobal"] === true) {
                const shortcuts = cfg["shortCut.shortcuts"] as Record<string, { global?: string[] | null }> | undefined;
                if (shortcuts && typeof shortcuts === "object") {
                    for (const [key, entry] of Object.entries(shortcuts)) {
                        if (entry?.global?.length) {
                            void hostApi.shortcutRegister(key, entry.global).catch(() => undefined);
                        }
                    }
                }
            }
        }).catch(() => undefined);
    }

    // -----------------------------------------------------------------------
    // 10. @shared/backup
    // -----------------------------------------------------------------------
    w["@shared/backup"] = {
        backupToWebdav: async (
            connection: { url: string; username: string; password: string },
            data: string,
        ) => {
            await hostApi.webdavBackup(connection, data);
        },
        restoreFromWebdav: async (
            connection: { url: string; username: string; password: string },
        ) => {
            return hostApi.webdavRestore(connection);
        },
    };

    // -----------------------------------------------------------------------
    // 11. @shared/service-manager
    // -----------------------------------------------------------------------
    w["@shared/service-manager"] = {
        setup: async () => undefined,
        getServiceHost: () => null,
        registerMflacStream: async (src: string, ekey: string, headers?: Record<string, string>) => {
            if (!isTauriRuntime() || !ekey) return src;
            return hostApi.proxyRegisterQmc2(src, ekey, headers).catch(() => src);
        },
        registerLunaStream: async (src: string, cek: string, headers?: Record<string, string>) => {
            if (!isTauriRuntime() || !cek) return src;
            return hostApi.proxyRegisterCenc(src, cek, headers).catch(() => src);
        },
    };

    // -----------------------------------------------------------------------
    // 12. @shared/node-runtime
    // -----------------------------------------------------------------------
    type DownloadStateCb = (state: {
        state: DownloadState;
        downloaded?: number;
        total?: number;
        msg?: string;
        filePath?: string;
    }) => void;
    const downloadCallbacks = new Map<string, DownloadStateCb>();
    const watcherAddListeners = new Set<(items: unknown[]) => void>();
    const watcherRemoveListeners = new Set<(paths: string[]) => void>();
    let watchedDirectories: string[] = [];

    const normalizeLocalTrack = (track: Record<string, unknown>) => ({
        ...track,
        platform: localPluginHash,
        $$localPath: track.localPath ?? track.$$localPath ?? "",
        localPath: track.localPath ?? track.$$localPath ?? "",
    });

    if (windowLabel === "main" && isTauriRuntime()) {
        try {
            void hostApi.onDownloadProgress((evt) => {
                if (evt.taskId === UPDATE_TASK_ID) {
                    for (const cb of updateProgressListeners) {
                        try {
                            cb({ downloaded: evt.downloaded ?? 0, total: evt.total ?? 0 });
                        } catch {
                            // ignore
                        }
                    }
                    return;
                }
                const cb = downloadCallbacks.get(evt.taskId);
                if (!cb) return;
                const mappedState = (DownloadState as Record<string, DownloadState>)[evt.state] ?? DownloadState.DOWNLOADING;
                cb({
                    state: mappedState,
                    downloaded: evt.downloaded,
                    total: evt.total,
                    msg: evt.msg,
                    filePath: evt.filePath,
                });
            }).catch(() => undefined);
            void hostApi.onLocalWatcherAdd((tracks) => {
                const normalized = tracks.map((t) => normalizeLocalTrack(t as Record<string, unknown>));
                for (const cb of watcherAddListeners) {
                    try {
                        cb(normalized);
                    } catch {
                        // ignore
                    }
                }
            }).catch(() => undefined);
            void hostApi.onLocalWatcherRemove((paths) => {
                for (const cb of watcherRemoveListeners) {
                    try {
                        cb(paths);
                    } catch {
                        // ignore
                    }
                }
            }).catch(() => undefined);
        } catch {
            // ignore outside Tauri
        }
    }

    w["@shared/node-runtime"] = {
        downloadFile: async (
            taskId: string,
            mediaSource: IMusic.IMusicSource,
            filePath: string,
            onStateChange: DownloadStateCb,
        ) => {
            if (!mediaSource?.url) {
                onStateChange({ state: DownloadState.ERROR, msg: "Missing download URL" });
                return;
            }
            downloadCallbacks.set(taskId, onStateChange);
            try {
                let effectiveUrl = mediaSource.url;
                let effectiveHeaders = mediaSource.headers;
                const extSource = mediaSource as IMusic.IMusicSource & { ekey?: string; cek?: string };
                if (isTauriRuntime() && extSource.ekey) {
                    effectiveUrl = await hostApi.proxyRegisterQmc2(
                        effectiveUrl,
                        extSource.ekey,
                        effectiveHeaders,
                    );
                    effectiveHeaders = undefined;
                } else if (isTauriRuntime() && extSource.cek) {
                    effectiveUrl = await hostApi.proxyRegisterCenc(
                        effectiveUrl,
                        extSource.cek,
                        effectiveHeaders,
                    );
                    effectiveHeaders = undefined;
                }
                const finalPath = await hostApi.downloadFile({
                    taskId,
                    url: effectiveUrl,
                    headers: effectiveHeaders,
                    userAgent: mediaSource.userAgent,
                    filePath,
                });
                onStateChange({ state: DownloadState.DONE, filePath: finalPath });
            } catch (error) {
                const normalized = normalizeHostError(error);
                const state = normalized.message.includes("canceled")
                    ? DownloadState.PAUSED
                    : DownloadState.ERROR;
                onStateChange({ state, msg: normalized.message });
            } finally {
                downloadCallbacks.delete(taskId);
            }
        },
        probeMediaSize: async (mediaSource: IMusic.IMusicSource) => {
            if (!isTauriRuntime() || !mediaSource?.url) return null;
            return hostApi.downloadProbeSize(
                mediaSource.url,
                mediaSource.headers,
                mediaSource.userAgent,
            ).catch(() => null);
        },
        abortDownload: async (taskId: string) => {
            if (!isTauriRuntime()) return;
            await hostApi.downloadAbort(taskId).catch(() => undefined);
        },
        postprocessDownloadedFile: async (
            filePathOrPayload: string | Record<string, unknown>,
            maybePayload?: Record<string, unknown> | null,
        ) => {
            if (!isTauriRuntime()) return;
            if (typeof filePathOrPayload === "string") {
                if (!maybePayload) return;
                await hostApi.downloadPostprocess({
                    ...maybePayload,
                    filePath: filePathOrPayload,
                });
            } else if (filePathOrPayload && typeof filePathOrPayload === "object") {
                await hostApi.downloadPostprocess(filePathOrPayload);
            }
        },
        transcodeDownloadedFile: async (
            filePathOrOptions: string | { mode: "off" | "auto"; mp3Bitrate: "192k" | "256k" | "320k" | "v0"; deleteSource: boolean },
            maybeOptions?: { mode: "off" | "auto"; mp3Bitrate: "192k" | "256k" | "320k" | "v0"; deleteSource: boolean },
        ) => {
            if (typeof filePathOrOptions !== "string" || !maybeOptions) {
                return { filePath: "", transcoded: false };
            }
            if (!isTauriRuntime()) {
                return { filePath: filePathOrOptions, transcoded: false };
            }
            return hostApi.downloadTranscode(filePathOrOptions, maybeOptions);
        },
        fetchCoverImage: async (url: string) => {
            if (!isTauriRuntime()) {
                throw new Error("Cover image proxy requires desktop runtime");
            }
            return hostApi.downloadFetchCover(url);
        },
        overwriteEmbeddedLyric: async (filePath: string, lyricContent: string) => {
            if (!isTauriRuntime()) return;
            await hostApi.downloadOverwriteLyric(filePath, lyricContent);
        },
        warmUp: async () => undefined,
        setupWatcher: async (initPaths?: string[]) => {
            watchedDirectories = [...(initPaths ?? [])];
            if (isTauriRuntime()) {
                await hostApi.watcherSetup(watchedDirectories).catch(() => undefined);
            }
        },
        closeWatcher: async () => {
            watchedDirectories = [];
            if (isTauriRuntime()) {
                await hostApi.watcherClose().catch(() => undefined);
            }
        },
        changeWatchPath: async (addPaths?: string[], removePaths?: string[]) => {
            const added = addPaths ?? [];
            const removed = removePaths ?? [];
            if (isTauriRuntime()) {
                await hostApi.watcherChangePaths(added, removed).catch(() => undefined);
            }
            if (added.length && isTauriRuntime()) {
                watchedDirectories = Array.from(new Set([...watchedDirectories, ...added]));
                const scanned = await hostApi.localScanPaths(added).catch(() => []);
                const normalized = scanned.map((t) => normalizeLocalTrack(t as Record<string, unknown>));
                if (normalized.length) {
                    for (const cb of watcherAddListeners) {
                        try {
                            cb(normalized);
                        } catch {
                            // ignore
                        }
                    }
                }
            }
            if (removed.length) {
                const removedSet = new Set(removed);
                watchedDirectories = watchedDirectories.filter((d) => !removedSet.has(d));
                for (const cb of watcherRemoveListeners) {
                    try {
                        cb(removed);
                    } catch {
                        // ignore
                    }
                }
            }
        },
        scanDirectories: async (initPaths?: string[]) => {
            if (!initPaths?.length || !isTauriRuntime()) return [];
            const tracks = await hostApi.localScanPaths(initPaths);
            return tracks.map((t) => normalizeLocalTrack(t as Record<string, unknown>)) as unknown as IMusic.IMusicItem[];
        },
        onWatcherAdd: (cb: (items: unknown[]) => void) => {
            watcherAddListeners.add(cb);
        },
        onWatcherRemove: (cb: (paths: string[]) => void) => {
            watcherRemoveListeners.add(cb);
        },
    };

    // -----------------------------------------------------------------------
    // 13. @shared/dlna
    // -----------------------------------------------------------------------
    const dlnaBridge: DlnaBridge = {
        discover: async () => {
            if (!isTauriRuntime()) return [];
            return hostApi.dlnaDiscover().catch(() => []);
        },
        command: async (cmd) => {
            if (!isTauriRuntime()) return null;
            return hostApi.dlnaCommand(cmd as unknown as Record<string, unknown>);
        },
    };
    w["@shared/dlna"] = dlnaBridge;

    // -----------------------------------------------------------------------
    // 14. @shared/mv-overlay
    // -----------------------------------------------------------------------
    const mvAudioListeners = new Set<(op: "suspend" | "restore") => void | Promise<void>>();
    if (windowLabel === "main" && typeof window !== "undefined") {
        window.addEventListener("baka-mv-overlay:closed", () => {
            for (const cb of mvAudioListeners) {
                try {
                    void cb("restore");
                } catch {
                    // ignore
                }
            }
        });
    }
    w["@shared/mv-overlay"] = {
        open: async (session: unknown) => {
            for (const cb of mvAudioListeners) {
                try {
                    await cb("suspend");
                } catch {
                    // ignore
                }
            }
            window.dispatchEvent(new CustomEvent("baka-mv-overlay:open", { detail: session }));
            return true;
        },
        onAudioRequest: (cb: (op: "suspend" | "restore") => void | Promise<void>) => {
            mvAudioListeners.add(cb);
            return () => {
                mvAudioListeners.delete(cb);
            };
        },
    };

    // Enable frameless window dragging (replacing Electron's -webkit-app-region: drag)
    setupFramelessWindowDrag(windowLabel);
}
