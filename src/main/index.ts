import { app, BrowserWindow, globalShortcut, nativeTheme, shell } from "electron";
import { execSync } from "child_process";
import fs from "fs";
import path from "path";
import { setAutoFreeze } from "immer";

const WINDOWS_APP_USER_MODEL_ID = "com.zencok.bakamusic";

if (process.platform === "win32") {
    const appUserModelId = app.isPackaged ? WINDOWS_APP_USER_MODEL_ID : `${WINDOWS_APP_USER_MODEL_ID}.dev`;
    app.setAppUserModelId(appUserModelId);

    // SMTC resolves the desktop app name from a matching Start menu shortcut.
    if (!app.isPackaged && process.env.npm_node_execpath && process.env.npm_execpath) {
        const shortcut = path.join(app.getPath("appData"), "Microsoft/Windows/Start Menu/Programs/BakaMusic (Dev).lnk");
        const cwd = app.getAppPath();
        const details = {
            target: process.env.npm_node_execpath,
            args: `"${process.env.npm_execpath}" run dev`,
            cwd,
            icon: path.join(cwd, "res/logo.ico"),
            iconIndex: 0,
            appUserModelId,
        };
        try {
            const existing = fs.existsSync(shortcut) ? shell.readShortcutLink(shortcut) : undefined;
            if (existing && existing.appUserModelId !== appUserModelId) {
                console.warn("BakaMusic development shortcut name already in use");
            } else if (!existing || Object.entries(details).some(([key, value]) =>
                existing[key as keyof typeof details] !== value)) {
                if (!shell.writeShortcutLink(shortcut, "create", details)) {
                    console.warn("Failed to register BakaMusic development shortcut");
                }
            }
        } catch (error) {
            console.warn("Failed to register BakaMusic development shortcut", error);
        }
    }
}

// Suppress Chromium GPU "Check failed: false" errors (non-fatal, Electron 25 known issue)
app.commandLine.appendSwitch("log-level", "3");

if (process.platform === "linux") {
    // The application owns MPRIS, including volume, repeat and remote playback.
    const disabledFeatures = app.commandLine.getSwitchValue("disable-features")
        .split(",").filter(Boolean);
    app.commandLine.appendSwitch("disable-features",
        [...new Set([...disabledFeatures, "HardwareMediaKeyHandling"])].join(","));
}

// Electron 40 on macOS 26.x can crash during startup when forcing this service
// into the browser process. Keep the optimization on other platforms.
if (process.platform !== "darwin") {
    app.commandLine.appendSwitch("enable-features", "RunVideoCaptureServiceInBrowserProcess");
}

if (!app.isPackaged) {
    process.env.ELECTRON_DISABLE_SECURITY_WARNINGS = "true";
}

// Force UTF-8 console output on Windows
if (process.platform === "win32") {
    try {
        execSync("chcp 65001", { stdio: "ignore" });
    } catch { /* ignore */ }
}
import { setupGlobalContext } from "@/shared/global-context/main";
import { setupI18n } from "@/shared/i18n/main";
import { handleDeepLink } from "./deep-link";
import logger from "@shared/logger/main";
import { isPlaybackActive } from "@/common/constant";
import ThumbBarUtil from "@/common/thumb-bar-util";
import windowManager from "@main/window-manager";
import AppConfig from "@shared/app-config/main";
import TrayManager from "@main/tray-manager";
import { IAppConfig } from "@/types/app-config";
import axios from "axios";
import { HttpsProxyAgent } from "https-proxy-agent";
import PluginManager from "@shared/plugin-manager/main";
import ServiceManager from "@shared/service-manager/main";
import utils from "@shared/utils/main";
import messageBus from "@shared/message-bus/main";
import shortCut from "@shared/short-cut/main";
import voidCallback from "@/common/void-callback";
import { toError } from "@/common/error-util";
import { setupIpcSecurity } from "@shared/ipc-security/main";
import { setupSessionSecurity } from "./electron-security";
import {
    registerThemeProtocolScheme,
    setupThemePackMain,
} from "@shared/themepack/main";
import NodeRuntimeManager from "@shared/node-runtime/main";
import { setupBackupMain } from "@shared/backup/main";
import NativePlaybackManager from "@shared/native-playback/main";
import { setupDlnaMain } from "@shared/dlna/main";
import MvOverlayManager from "@shared/mv-overlay/main";

registerThemeProtocolScheme([{
    scheme: "bakamusic-stream",
    privileges: { standard: true, secure: true, supportFetchAPI: true, corsEnabled: true, stream: true },
}]);

// portable
if (process.platform === "win32") {
    try {
        const appPath = app.getPath("exe");
        const portablePath = path.resolve(appPath, "../portable");
        const portableFolderStat = fs.statSync(portablePath);
        if (portableFolderStat.isDirectory()) {
            const appPathNames = ["appData", "userData"];
            appPathNames.forEach((it) => {
                app.setPath(it, path.resolve(portablePath, it));
            });
        }
    } catch {
        // pass
    }
}

setAutoFreeze(false);

if (process.defaultApp) {
    if (process.argv.length >= 2) {
        app.setAsDefaultProtocolClient("bakamusic", process.execPath, [
            path.resolve(process.argv[1] ?? ""),
        ]);
    }
} else {
    app.setAsDefaultProtocolClient("bakamusic");
}

// Quit when all windows are closed, except on macOS. There, it's common
// for applications and their menu bar to stay active until the user quits
// explicitly with Cmd + Q.
app.on("window-all-closed", () => {
    if (process.platform !== "darwin") {
        app.quit();
    }
});

app.on("activate", () => {
    // On OS X it's common to re-create a window in the app when the
    // dock icon is clicked and there are no other windows open.
    if (BrowserWindow.getAllWindows().length === 0) {
        windowManager.showMainWindow();
    }
});

if (!app.requestSingleInstanceLock()) {
    app.exit(0);
}

app.on("second-instance", (_evt, commandLine) => {
    if (windowManager.mainWindow) {
        windowManager.showMainWindow();
    }

    if (process.platform !== "darwin") {
        handleDeepLink(commandLine[commandLine.length - 1] ?? "");
    }
});

app.on("open-url", (_evt, url) => {
    handleDeepLink(url);
});

app.on("will-quit", () => {
    globalShortcut.unregisterAll();
});

// In this file you can include the rest of your app's specific main process
// code. You can also put them in separate files and import them here.
app.whenReady().then(async () => {
    logger.logPerf("App Ready");
    setupIpcSecurity(windowManager);
    setupSessionSecurity();
    await setupThemePackMain();
    setupGlobalContext();
    await AppConfig.setup(windowManager);

    await setupI18n({
        getDefaultLang() {
            return AppConfig.getConfig("normal.language") ?? null;
        },
        onLanguageChanged(lang) {
            AppConfig.setConfig({
                "normal.language": lang,
            });
            if (process.platform === "win32") {
                const mainWindow = windowManager.mainWindow;
                if (mainWindow) {
                    ThumbBarUtil.setThumbBarButtons(
                        mainWindow,
                        isPlaybackActive(messageBus.getAppState().playerState),
                    );
                }
            }
            TrayManager.refreshLocalization();
        },
    });
    utils.setup(windowManager);
    setupBackupMain();
    setupDlnaMain();
    NodeRuntimeManager.setup(windowManager);
    MvOverlayManager.setup(windowManager);
    NativePlaybackManager.setup(windowManager);
    PluginManager.setup(windowManager);
    TrayManager.setup(windowManager);
    shortCut.setup().then(voidCallback);
    logger.logPerf("Create Main Window");
    // Setup message bus & app state
    messageBus.onAppStateChange((_, patch) => {
        if ("musicItem" in patch) {
            TrayManager.buildTrayMenu();
            const musicItem = patch.musicItem;
            const mainWindow = windowManager.mainWindow;

            // 主窗口可能已销毁而应用仍存活（歌词窗口撑着），此时不能再操作它。
            if (mainWindow && !mainWindow.isDestroyed()) {
                const thumbStyle = AppConfig.getConfig("normal.taskbarThumb");
                if (process.platform === "win32" && thumbStyle === "artwork") {
                    ThumbBarUtil.setThumbImage(mainWindow, musicItem?.artwork ?? "");
                }
                if (musicItem) {
                    mainWindow.setTitle(
                        musicItem.title + (musicItem.artist ? ` - ${musicItem.artist}` : ""),
                    );
                } else {
                    mainWindow.setTitle(app.name);
                }
            }
        } else if ("playerState" in patch) {
            TrayManager.buildTrayMenu();
            const playerState = patch.playerState;

            if (process.platform === "win32") {
                const mainWindow = windowManager.mainWindow;
                if (mainWindow && !mainWindow.isDestroyed()) {
                    ThumbBarUtil.setThumbBarButtons(
                        mainWindow,
                        isPlaybackActive(playerState),
                    );
                }
            }
        } else if ("repeatMode" in patch) {
            TrayManager.buildTrayMenu();
        } else if ("lyricText" in patch && process.platform === "darwin") {
            if (AppConfig.getConfig("lyric.enableStatusBarLyric")) {
                TrayManager.setTitle(patch.lyricText ?? "");
            } else {
                TrayManager.setTitle("");
            }
        }
    });

    messageBus.setup(windowManager);

    // Repaint the taskbar artwork when the OS switches schemes. This matters
    // when no track artwork is available and the scheme-specific default cover
    // is being shown.
    nativeTheme.on("updated", () => {
        if (process.platform !== "win32") {
            return;
        }
        const mainWindow = windowManager.mainWindow;
        if (!mainWindow || mainWindow.isDestroyed()) {
            return;
        }
        if (AppConfig.getConfig("normal.taskbarThumb") !== "artwork") {
            return;
        }
        const musicItem = messageBus.getAppState().musicItem;
        void ThumbBarUtil.setThumbImage(mainWindow, musicItem?.artwork ?? "");
    });

    windowManager.showMainWindow();
    bootstrap();

});

async function bootstrap() {
    ServiceManager.setup(windowManager);

    const downloadPath = AppConfig.getConfig("download.path");
    if (!downloadPath) {
        AppConfig.setConfig({
            "download.path": app.getPath("downloads"),
        });
    }

    const minimodeEnabled = AppConfig.getConfig("private.minimode");

    if (minimodeEnabled) {
        windowManager.showMiniModeWindow();
    }

    /** 一些初始化设置 */
    // 初始化桌面歌词
    const desktopLyricEnabled = AppConfig.getConfig("lyric.enableDesktopLyric");

    if (desktopLyricEnabled) {
        windowManager.showLyricWindow();
    }

    AppConfig.onConfigUpdated((patch) => {
        // 桌面歌词锁定状态
        if ("lyric.lockLyric" in patch) {
            const lyricWindow = windowManager.lyricWindow;
            const lockState = patch["lyric.lockLyric"];

            if (!lyricWindow) {
                return;
            }
            if (lockState) {
                lyricWindow.setIgnoreMouseEvents(true, {
                    forward: true,
                });
            } else {
                lyricWindow.setIgnoreMouseEvents(false);
            }
        }
        if ("shortCut.enableGlobal" in patch) {
            const enableGlobal = patch["shortCut.enableGlobal"];
            if (enableGlobal) {
                shortCut.registerAllGlobalShortCuts();
            } else {
                shortCut.unregisterAllGlobalShortCuts();
            }
        }
    });


    // 初始化代理
    const proxyConfigKeys: Array<keyof IAppConfig> = [
        "network.proxy.enabled",
        "network.proxy.host",
        "network.proxy.port",
        "network.proxy.username",
        "network.proxy.password",
    ];

    AppConfig.onConfigUpdated((patch, config) => {
        let proxyUpdated = false;
        for (const proxyConfigKey of proxyConfigKeys) {
            if (proxyConfigKey in patch) {
                proxyUpdated = true;
                break;
            }
        }

        if (proxyUpdated) {
            if (config["network.proxy.enabled"]) {
                handleProxy(true, config["network.proxy.host"], config["network.proxy.port"], config["network.proxy.username"], config["network.proxy.password"]);
            } else {
                handleProxy(false);
            }
        }
    });

    handleProxy(
        AppConfig.getConfig("network.proxy.enabled") === true,
        AppConfig.getConfig("network.proxy.host"),
        AppConfig.getConfig("network.proxy.port"),
        AppConfig.getConfig("network.proxy.username"),
        AppConfig.getConfig("network.proxy.password"),
    );


}


function handleProxy(enabled: boolean, host?: string | null, port?: string | null, username?: string | null, password?: string | null) {
    try {
        if (!enabled) {
            axios.defaults.httpAgent = undefined;
            axios.defaults.httpsAgent = undefined;
        } else if (host) {
            const proxyUrl = new URL(host);
            proxyUrl.port = port ?? "";
            proxyUrl.username = username ?? "";
            proxyUrl.password = password ?? "";
            const agent = new HttpsProxyAgent(proxyUrl);

            axios.defaults.httpAgent = agent;
            axios.defaults.httpsAgent = agent;
        } else {
            throw new Error("Unknown Host");
        }
    } catch (error) {
        logger.logError("Fail to update proxy config", toError(error));
        axios.defaults.httpAgent = undefined;
        axios.defaults.httpsAgent = undefined;
    }
}
