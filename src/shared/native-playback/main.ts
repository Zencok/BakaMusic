import { app, ipcMain, protocol } from "electron";
import fs from "fs";
import { AudioRuntimeClient, audioRuntimePath } from "@/common/audio-runtime-client";
import getResourcePath from "@/common/get-resource-path";
import type { IWindowManager } from "@/types/window-manager";
import { assertFiniteNumber, assertIpcPayload, assertIpcSender, assertPlainObject, assertString } from "@shared/ipc-security/main";
import logger from "@shared/logger/main";
import messageBus from "@shared/message-bus/main";
import type { INativePlaybackCapabilities, INativePlaybackSnapshot, NativeVideoCommand } from "./common";
import { PlaybackSourceBroker, PLAYBACK_STREAM_PROTOCOL, validateMediaSourceId } from "./source-broker";
import systemMediaControls, { type SystemMediaAction } from "./system-media-controls";
import { VideoSourceBroker } from "./video-broker";

export function validatePlaybackSnapshot(value: unknown): INativePlaybackSnapshot {
    assertIpcPayload(value, 8192);
    assertPlainObject(value, "playback snapshot");
    const sourceId = validateMediaSourceId(value.sourceId);
    if (!["none", "buffering", "playing", "paused", "error"].includes(value.state as string)) throw new Error("Invalid playback state");
    assertFiniteNumber(value.currentTime, "position", 0, 1e9);
    assertFiniteNumber(value.duration, "duration", 0, 1e9);
    assertFiniteNumber(value.volume, "volume", 0, 1);
    assertFiniteNumber(value.speed, "speed", 0.25, 4);
    if (value.error !== undefined) assertString(value.error, "playback error", 4096, true);
    if (value.errorKind !== undefined && value.errorKind !== "playback" && value.errorKind !== "audio-device") throw new Error("Invalid playback error kind");
    return { sourceId, state: value.state as INativePlaybackSnapshot["state"], currentTime: value.currentTime,
        duration: value.duration, volume: value.volume, speed: value.speed,
        ended: value.ended === true, error: value.error as string | undefined,
        errorKind: value.errorKind as INativePlaybackSnapshot["errorKind"],
        audioDeviceRemoved: value.audioDeviceRemoved === true, audioDeviceAdded: value.audioDeviceAdded === true };
}

class ChromiumPlaybackManager {
    private readonly decoderPath = audioRuntimePath(getResourcePath(""));
    private readonly broker = new PlaybackSourceBroker(new AudioRuntimeClient(this.decoderPath));
    private readonly videoBroker = new VideoSourceBroker(new AudioRuntimeClient(this.decoderPath));
    private windowManager!: IWindowManager;
    private audioSourceId = "";
    private videoSourceId = "";

    setup(windowManager: IWindowManager) {
        this.windowManager = windowManager;
        protocol.handle(PLAYBACK_STREAM_PROTOCOL, (request) => new URL(request.url).hostname === "video"
            ? this.videoBroker.handle(request) : this.broker.handle(request));
        messageBus.onAppStateChange((_state, patch) => {
            if ("musicItem" in patch) systemMediaControls.setMusicItem(patch.musicItem ?? null);
            if (patch.repeatMode) systemMediaControls.setRepeatMode(patch.repeatMode);
        });
        windowManager.on("WindowCreated", ({ windowName, browserWindow }) => {
            if (windowName !== "main" && windowName !== "mv") return;
            const owner = browserWindow.webContents.id;
            const release = () => {
                void this.broker.release(owner).catch((error) => logger.logError("Media cleanup failed", error));
                void this.videoBroker.release(owner).catch((error) => logger.logError("Video cleanup failed", error));
                if (windowName === "mv") this.endVideo();
                else {
                    this.audioSourceId = ""; systemMediaControls.resetMedia();
                }
            };
            browserWindow.webContents.on("did-start-navigation", (_event, _url, isInPlace, isMainFrame) => {
                if (isMainFrame && !isInPlace) release();
            });
            browserWindow.webContents.on("render-process-gone", release);
            browserWindow.once("closed", release);
            if (windowName === "mv") systemMediaControls.attachVideoWindow(browserWindow);
            if (windowName === "main") {
                systemMediaControls.attachWindow(browserWindow, (event) => this.handleSystemMediaAction(event));
                systemMediaControls.setMusicItem(messageBus.getAppState().musicItem ?? null);
                const repeatMode = messageBus.getAppState().repeatMode;
                if (repeatMode) systemMediaControls.setRepeatMode(repeatMode);
            }
        });
        ipcMain.handle("@shared/native-playback/media-session-ready", (event) => {
            assertIpcSender(event, ["main", "mv"]);
            systemMediaControls.refreshRenderer(event.sender.id);
        });
        ipcMain.handle("@shared/native-playback/media-session-action", (event, sourceId, action) => {
            assertIpcSender(event, ["main", "mv"]);
            assertString(sourceId, "media identity", 512);
            assertIpcPayload(action, 4096);
            assertPlainObject(action, "media action");
            systemMediaControls.handleRendererAction(event.sender.id, sourceId, action as unknown as SystemMediaAction);
        });
        ipcMain.handle("@shared/native-playback/remote-snapshot", (event, value) => {
            assertIpcSender(event, ["main"]);
            const snapshot = validatePlaybackSnapshot(value);
            if (!snapshot.sourceId.startsWith("remote-")) throw new Error("Invalid remote playback identity");
            systemMediaControls.setPlaybackSnapshot(snapshot);
        });
        ipcMain.handle("@shared/native-playback/capabilities", (event): INativePlaybackCapabilities => {
            assertIpcSender(event, ["main"]);
            return { available: true, engine: "chromium-rust", mediaBackend: "chromium", protocols: ["http", "https", "file"],
                rustDecoderAvailable: fs.existsSync(this.decoderPath), systemMediaControls: systemMediaControls.available,
                systemMediaControlsActive: systemMediaControls.active };
        });
        ipcMain.handle("@shared/native-playback/prepare-source", (event, value) => {
            assertIpcSender(event, ["main", "mv"]);
            assertIpcPayload(value, 128 * 1024);
            return this.broker.prepare(event.sender.id, value);
        });
        ipcMain.handle("@shared/native-playback/release-source", (event, sourceId) => {
            assertIpcSender(event, ["main", "mv"]);
            return this.broker.release(event.sender.id, validateMediaSourceId(sourceId));
        });
        ipcMain.handle("@shared/native-playback/prepare-video", (event, value) => {
            assertIpcSender(event, ["mv"]);
            assertIpcPayload(value, 128 * 1024);
            return this.videoBroker.prepare(event.sender.id, value);
        });
        ipcMain.handle("@shared/native-playback/update-video-clock", (event, value) => {
            assertIpcSender(event, ["mv"]);
            assertIpcPayload(value, 4096);
            return this.videoBroker.update(event.sender.id, value);
        });
        ipcMain.handle("@shared/native-playback/release-video", (event, sourceId) => {
            assertIpcSender(event, ["mv"]);
            return this.videoBroker.release(event.sender.id, validateMediaSourceId(sourceId));
        });
        ipcMain.handle("@shared/native-playback/publish-snapshot", (event, value) => {
            assertIpcSender(event, ["main"]);
            const snapshot = validatePlaybackSnapshot(value);
            if (!this.broker.has(event.sender.id, snapshot.sourceId)
                && !(snapshot.sourceId === this.audioSourceId && snapshot.state === "none")) return;
            this.audioSourceId = snapshot.sourceId;
            systemMediaControls.setPlaybackSnapshot(snapshot);
            event.sender.send("@shared/native-playback/snapshot", snapshot);
        });
        ipcMain.handle("@shared/native-playback/begin-video-session", (event, value) => {
            assertIpcSender(event, ["mv"]);
            assertIpcPayload(value, 64 * 1024);
            assertPlainObject(value, "video session");
            const sourceId = validateMediaSourceId(value.sourceId);
            for (const field of ["title", "artist", "album", "appMediaId"]) assertString(value[field], field, 512, true);
            assertString(value.artwork, "artwork", 32_768, true);
            this.videoSourceId = sourceId;
            systemMediaControls.beginVideo({ title: value.title as string, artist: value.artist as string,
                album: value.album as string, artwork: value.artwork, appMediaId: value.appMediaId as string });
        });
        ipcMain.handle("@shared/native-playback/end-video-session", (event, sourceId) => {
            assertIpcSender(event, ["mv"]);
            if (validateMediaSourceId(sourceId) === this.videoSourceId) this.endVideo();
        });
        ipcMain.handle("@shared/native-playback/publish-video-snapshot", (event, value) => {
            assertIpcSender(event, ["mv"]);
            const snapshot = validatePlaybackSnapshot(value);
            if (snapshot.sourceId === this.videoSourceId) systemMediaControls.setVideoPlaybackSnapshot(snapshot);
        });
        app.once("before-quit", () => {
            this.broker.dispose(); this.videoBroker.dispose(); systemMediaControls.dispose();
        });
    }

    private endVideo() {
        this.videoSourceId = "";
        systemMediaControls.endVideo();
    }

    private handleSystemMediaAction(event: SystemMediaAction) {
        if (event.action === "raise") {
            this.windowManager.showMainWindow(); return;
        }
        if (event.action === "quit") {
            app.quit(); return;
        }
        if (event.action === "repeat") {
            messageBus.sendCommand("SetRepeatMode", event.mode); return;
        }
        if (this.videoSourceId) {
            const window = this.windowManager.mvWindow;
            if (!window || window.isDestroyed()) return;
            let command: NativeVideoCommand | undefined;
            const sourceId = this.videoSourceId;
            if (event.action === "play" || event.action === "pause") command = { operation: event.action, sourceId };
            if (event.action === "seek") command = { operation: "seek", sourceId, seconds: event.position };
            if (event.action === "volume") command = { operation: "volume", sourceId, volume: event.volume };
            if (event.action === "rate") command = { operation: "speed", sourceId, speed: event.rate };
            if (event.action === "stop") {
                window.webContents.send("@shared/native-playback/video-command", { operation: "pause", sourceId });
                command = { operation: "seek", sourceId, seconds: 0 };
            }
            if (command) window.webContents.send("@shared/native-playback/video-command", command);
            return;
        }
        switch (event.action) {
            case "play": messageBus.sendCommand("ResumePlayback"); break;
            case "pause": messageBus.sendCommand("PausePlayback"); break;
            case "stop": messageBus.sendCommand("PausePlayback"); messageBus.sendCommand("SeekPlayback", 0); break;
            case "next": messageBus.sendCommand("SkipToNext"); break;
            case "previous": messageBus.sendCommand("SkipToPrevious"); break;
            case "seek": messageBus.sendCommand("SeekPlayback", event.position); break;
            case "volume": messageBus.sendCommand("SetPlaybackVolume", event.volume); break;
            case "rate": messageBus.sendCommand("SetPlaybackRate", event.rate); break;
        }
    }
}

export default new ChromiumPlaybackManager();
