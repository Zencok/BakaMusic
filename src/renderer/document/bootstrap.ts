import { isPlaybackActive, localPluginHash, PlayerState, RepeatMode, supportLocalMediaType } from "@/common/constant";
import MusicSheet from "../core/music-sheet";
import trackPlayer from "../core/track-player";
import { setAutoFreeze } from "immer";
import Downloader from "../core/downloader";
import AppConfig from "@shared/app-config/renderer";
import { i18n, setupI18n } from "@/shared/i18n/renderer";
import ThemePack from "@/shared/themepack/renderer";
import { setupListeningStatistics } from "../core/listening-statistics";
import ServiceManager from "@shared/service-manager/renderer";
import { CurrentTime, PlayerEvents } from "@renderer/core/track-player/enum";
import { appWindowUtil, fsUtil } from "@shared/utils/renderer";
import { hostApi } from "@/host-api";
import PluginManager from "@shared/plugin-manager/renderer";
import messageBus from "@shared/message-bus/renderer/main";
import throttle from "lodash.throttle";
import { IAppState } from "@shared/message-bus/type";
import { musicDetailShownStore } from "@renderer/components/MusicDetail/store";
import shortCut from "@shared/short-cut/renderer";
import { applyUiStyle } from "@renderer/utils/ui-style";
import { toast } from "react-toastify";
import setupKeyboardAccessibility from "@renderer/utils/accessibility";
import mvOverlay from "@shared/mv-overlay/renderer-main";
import { migrateLegacyRendererDataIfNeeded } from "../core/legacy-migration";


setAutoFreeze(false);

export default async function () {
    setupKeyboardAccessibility();
    let migrationError: string | null = null;
    const migratedFromLegacy = await migrateLegacyRendererDataIfNeeded().catch((error) => {
        migrationError = error instanceof Error ? error.message : String(error);
        return false;
    });
    await Promise.all([
        AppConfig.setup(),
        setupI18n(),
        MusicSheet.frontend.setupMusicSheets(),
    ]);
    if (migratedFromLegacy) {
        toast.success("已自动从旧版 BakaMusic 迁移歌单、插件、主题与听歌统计");
    } else if (migrationError) {
        toast.warn(`旧版数据自动迁移失败：${migrationError}`);
    }
    // Apply UI style as early as possible after config is ready
    applyUiStyle(AppConfig.getConfig("normal.uiStyle"));
    AppConfig.onConfigUpdate((patch, config) => {
        if ("normal.uiStyle" in patch) {
            applyUiStyle(config["normal.uiStyle"]);
        }
    });

    await trackPlayer.setup();
    mvOverlay.onAudioRequest(async (operation) => {
        if (operation === "suspend") {
            await trackPlayer.suspendForVideo();
        } else {
            trackPlayer.restoreAfterVideo();
        }
    });
    shortCut.setup();
    dropHandler();
    if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
        void hostApi.onOpenFile(async ({ path: openedPath }) => {
            if (!openedPath) return;
            if (openedPath.toLowerCase().endsWith(".mftheme")) {
                const themeConfig = await ThemePack.installThemePack(openedPath).catch(() => null);
                if (themeConfig) {
                    await ThemePack.selectTheme(themeConfig);
                }
            } else if (supportLocalMediaType.some((ext) => openedPath.toLowerCase().endsWith(ext))) {
                const item = await PluginManager.invoke(
                    { platform: localPluginHash },
                    "links.resolve",
                    { url: openedPath, kind: "music" },
                ).catch(() => null);
                if (item) {
                    trackPlayer.playMusicWithReplaceQueue([item as IMusic.IMusicItem]);
                }
            }
        }).catch(() => undefined);
    }
    clearDefaultBehavior();
    setupCommandAndEvents();

    // Non-blocking background initialization after critical first paint is ready
    if (AppConfig.getConfig("lyric.enableDesktopLyric")) {
        appWindowUtil.setLyricWindow(true);
    }
    void Promise.all([
        PluginManager.setup().catch(() => undefined),
        setupListeningStatistics().catch(() => undefined),
        Downloader.setupDownloader().catch(() => undefined),
        ServiceManager.setup().catch(() => undefined),
    ]).then(() => {
        if (AppConfig.getConfig("plugin.autoUpdatePlugin")) {
            const lastUpdated = +(localStorage.getItem("pluginLastupdatedTime") || 0);
            const now = Date.now();
            if (Math.abs(now - lastUpdated) > 86400000) {
                localStorage.setItem("pluginLastupdatedTime", `${now}`);
                void PluginManager.updateAllPlugins().catch(() => undefined);
            }
        }
    });
}

function getDroppedFilePath(file: File) {
    return fsUtil.getPathForFile(file);
}

function dropHandler() {
    document.addEventListener("drop", async (event) => {
        event.preventDefault();
        event.stopPropagation();

        const validMusicList: IMusic.IMusicItem[] = [];
        const fileList = event.dataTransfer?.files;
        if (!fileList) {
            return;
        }

        for (const f of fileList) {
            const filePath = getDroppedFilePath(f);

            if (!filePath) {
                continue;
            }

            if (f.type === "" && (await fsUtil.isFolder(filePath))) {
                const importedMusicList = await PluginManager.invoke({ platform: localPluginHash }, "links.resolve", { url: filePath, kind: "sheet" });
                const importedItems = Array.isArray(importedMusicList)
                    ? importedMusicList
                    : importedMusicList?.musicList ?? [];
                if (importedItems.length) {
                    validMusicList.push(
                        ...importedItems,
                    );
                }
            } else if (
                supportLocalMediaType.some((postfix) =>
                    filePath.toLocaleLowerCase().endsWith(postfix))
            ) {
                const importedMusicItem = await PluginManager.invoke({
                    platform: localPluginHash,
                }, "links.resolve", { url: filePath, kind: "music" });
                if (importedMusicItem) {
                    validMusicList.push(importedMusicItem as IMusic.IMusicItem);
                }
            } else if (filePath.endsWith(".mftheme")) {
                // 主题包
                const themeConfig = await ThemePack.installThemePack(filePath);
                if (themeConfig) {
                    await ThemePack.selectTheme(themeConfig);
                }
            }
        }
        if (validMusicList.length) {
            trackPlayer.playMusicWithReplaceQueue(validMusicList);
        }
    });

    document.addEventListener("dragover", (e) => {
        e.preventDefault();
        e.stopPropagation();
    });
}

function clearDefaultBehavior() {
    const killSpaceBar = function (evt: any) {
        // https://greasyfork.org/en/scripts/25035-disable-space-bar-scrolling/code
        const target = evt.target || {},
            isInput =
                "INPUT" == target.tagName ||
                "TEXTAREA" == target.tagName ||
                "SELECT" == target.tagName ||
                "EMBED" == target.tagName;

        // if we're an input or not a real target exit
        if (isInput || !target.tagName) return;

        // if we're a fake input like the comments exit
        if (
            target &&
            target.getAttribute &&
            target.getAttribute("role") === "textbox"
        )
            return;

        // ignore the space
        if (evt.keyCode === 32) {
            evt.preventDefault();
        }
    };

    document.addEventListener("keydown", killSpaceBar, false);
}


/** 设置事件 */
function setupCommandAndEvents() {
    messageBus.onCommand("SkipToNext", () => {
        trackPlayer.skipToNext();
    });
    messageBus.onCommand("SkipToPrevious", () => {
        trackPlayer.skipToPrev();
    });
    messageBus.onCommand("TogglePlayerState", () => {
        if (isPlaybackActive(trackPlayer.playerState)) {
            trackPlayer.pause();
        } else {
            trackPlayer.resume();
        }
    });
    messageBus.onCommand("ResumePlayback", () => {
        trackPlayer.resume();
    });
    messageBus.onCommand("PausePlayback", () => {
        trackPlayer.pause();
    });
    messageBus.onCommand("SeekPlayback", (seconds) => {
        if (Number.isFinite(seconds) && seconds >= 0) {
            trackPlayer.seekTo(seconds);
        }
    });
    messageBus.onCommand("SetPlaybackVolume", (volume) => {
        if (Number.isFinite(volume)) {
            trackPlayer.setVolume(Math.min(1, Math.max(0, volume)));
        }
    });
    messageBus.onCommand("SetPlaybackRate", (rate) => {
        if (Number.isFinite(rate)) {
            trackPlayer.setSpeed(Math.min(4, Math.max(0.25, rate)));
        }
    });
    messageBus.onCommand("SetRepeatMode", (mode) => {
        trackPlayer.setRepeatMode(mode);
    });
    messageBus.onCommand("VolumeUp", (val = 0.04) => {
        trackPlayer.adjustVolume(Math.abs(val));
    });

    messageBus.onCommand("VolumeDown", (val = 0.04) => {
        trackPlayer.adjustVolume(-Math.abs(val));
    });

    messageBus.onCommand("ToggleFavorite", async (item) => {
        const realItem = item || trackPlayer.currentMusic;
        if (!realItem) {
            return;
        }

        if (MusicSheet.frontend.isFavoriteMusic(realItem)) {
            MusicSheet.frontend.removeMusicFromFavorite(realItem);
        } else {
            MusicSheet.frontend.addMusicToFavorite(realItem);
        }
    });

    messageBus.onCommand("ToggleDesktopLyric", () => {
        const enableDesktopLyric = AppConfig.getConfig("lyric.enableDesktopLyric");
        appWindowUtil.setLyricWindow(!enableDesktopLyric);
        AppConfig.setConfig({
            "lyric.enableDesktopLyric": !enableDesktopLyric,
        });
    });

    messageBus.onCommand("OpenMusicDetailPage", () => {
        musicDetailShownStore.setValue(true);
    });

    messageBus.onCommand("ToggleMainWindowVisible", () => {
        appWindowUtil.toggleMainWindowVisible();
    });

    // Global F11: toggle OS fullscreen on any page (not only music detail).
    // MusicDetail listens to fullscreen-changed for immersive chrome when open.
    // Debounce matches MusicDetail's toggle debounce so both always agree on
    // which press wins. While the detail page is shown its veil choreography
    // leads: defer the un-animatable OS snap into the veil's opacity-0 hold.
    let lastMainWindowF11At = 0;
    appWindowUtil.onMainWindowF11?.(() => {
        const now = Date.now();
        if (now - lastMainWindowF11At < 400) {
            return;
        }
        lastMainWindowF11At = now;
        if (musicDetailShownStore.getValue()) {
            setTimeout(() => {
                void appWindowUtil.toggleMainWindowFullScreen?.();
            }, 90);
            return;
        }
        void appWindowUtil.toggleMainWindowFullScreen?.();
    });

    messageBus.onCommand("PlayMusicById", (data) => {
        if (!data?.platform || !data?.id) {
            return;
        }

        void trackPlayer
            .playMusicById(data.platform, data.id, data.quality)
            .then(() => {
                toast.success(i18n.t("plugin.play_by_id_success"));
            })
            .catch(() => {
                toast.warn(i18n.t("plugin.play_by_id_failed"));
            });
    });


    const sendAppStateTo = (to?: "main" | number) => {
        const appState: IAppState = {
            repeatMode: trackPlayer.repeatMode || RepeatMode.Queue,
            playerState: trackPlayer.playerState || PlayerState.None,
            musicItem: trackPlayer.currentMusicBasicInfo || null,
            lyricText: trackPlayer.lyric?.currentLrc?.lrc || null,
            parsedLrc: trackPlayer.lyric?.currentLrc || null,
            fullLyric: trackPlayer.lyric?.parser?.getLyricItems() || [],
            progress: trackPlayer.progress?.currentTime || 0,
            duration: trackPlayer.progress?.duration || 0,
            lyricClock: {
                anchorProgress: trackPlayer.progress?.currentTime || 0,
                sentAt: Date.now(),
                speed: trackPlayer.speed || 1,
                playerState: trackPlayer.playerState || PlayerState.None,
            },
        };

        messageBus.syncAppState(appState, to);
    };

    messageBus.onCommand("SyncAppState", (_, from) => {
        sendAppStateTo(from);
    });
    // A restored extension window can request state before this handler is ready.
    // Broadcast once after registration so its cover and metadata are not lost
    // even though MusicChanged already fired during TrackPlayer.setup().
    sendAppStateTo();

    // 状态同步
    trackPlayer.on(PlayerEvents.StateChanged, state => {
        messageBus.syncAppState({
            playerState: state,
            lyricClock: {
                anchorProgress: trackPlayer.progress?.currentTime || 0,
                sentAt: Date.now(),
                speed: trackPlayer.speed || 1,
                playerState: state,
            },
        });
    });

    trackPlayer.on(PlayerEvents.RepeatModeChanged, mode => {
        messageBus.syncAppState({
            repeatMode: mode,
        });
    });

    trackPlayer.on(PlayerEvents.CurrentLyricChanged, lyric => {
        messageBus.syncAppState({
            lyricText: lyric?.lrc ?? null,
            parsedLrc: lyric,
        });
    });

    trackPlayer.on(PlayerEvents.LyricChanged, lyric => {
        messageBus.syncAppState({
            fullLyric: lyric?.getLyricItems?.() || [],
            // Keep the active line in sync when full lyrics first arrive (startup
            // restore, track change) — CurrentLyricChanged alone may not fire yet.
            parsedLrc: trackPlayer.lyric?.currentLrc ?? null,
            lyricText: trackPlayer.lyric?.currentLrc?.lrc ?? null,
        });
    });

    const progressChangedHandler = throttle((currentTime: CurrentTime) => {
        messageBus.syncAppState({
            progress: currentTime?.currentTime || 0,
            duration: currentTime.duration || 0,
            lyricClock: {
                anchorProgress: currentTime?.currentTime || 0,
                sentAt: Date.now(),
                speed: trackPlayer.speed || 1,
                playerState: trackPlayer.playerState,
            },
        });
    }, 250);

    trackPlayer.on(PlayerEvents.ProgressChanged, progressChangedHandler);

    trackPlayer.on(PlayerEvents.MusicChanged, (musicItem) => {
        if (!musicItem) {
            messageBus.syncAppState({
                musicItem: null,
                lyricText: null,
                fullLyric: [],
                parsedLrc: null,
                progress: 0,
                duration: 0,
            });
            return;
        }

        messageBus.syncAppState({
            musicItem,
            lyricText: null,
            fullLyric: [],
            parsedLrc: null,
            progress: 0,
            duration: 0,
        });
    });
}
