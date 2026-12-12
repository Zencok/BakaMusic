import type { ISystemMediaControlsUpdate, SystemMediaAction } from "./system-media-controls";
import logger from "@shared/logger/renderer";

export interface MediaSessionBridge {
    onMediaSession(callback: (value: ISystemMediaControlsUpdate | null) => void): () => void;
    mediaSessionReady(): Promise<void>;
    mediaSessionAction(sourceId: string, event: SystemMediaAction): Promise<void>;
}

/** One publisher per WebContents; main selects the renderer containing audible media. */
export function installMediaSession(bridge: MediaSessionBridge, session = navigator.mediaSession) {
    if (!session) return () => undefined;
    let current: ISystemMediaControlsUpdate | null = null;
    let metadataKey = "";
    let actionsKey = "";
    const handlers = ["play", "pause", "stop", "seekto", "seekbackward", "seekforward", "nexttrack", "previoustrack"] as const;
    const clear = () => {
        for (const action of handlers) {
            try {
                session.setActionHandler(action, null);
            } catch { /* Optional platform action. */ }
        }
        session.metadata = null;
        session.playbackState = "none";
        session.setPositionState?.();
        metadataKey = "";
        actionsKey = "";
    };
    const remove = bridge.onMediaSession((value) => {
        current = value;
        if (!value) {
            clear();
            return;
        }
        const key = JSON.stringify([value.appMediaId, value.title, value.artist, value.album, value.artwork]);
        if (key !== metadataKey) {
            session.metadata = new MediaMetadata({ title: value.title, artist: value.artist, album: value.album,
                artwork: value.artwork ? [{ src: value.artwork }] : [] });
            metadataKey = key;
        }
        session.playbackState = value.state === "playing" || value.state === "buffering" ? "playing"
            : value.state === "paused" ? "paused" : "none";
        if (Number.isFinite(value.duration) && value.duration > 0) {
            session.setPositionState?.({ duration: value.duration, playbackRate: value.playbackRate,
                position: Math.min(value.duration, Math.max(0, value.position)) });
        } else session.setPositionState?.();
        const nextActionsKey = JSON.stringify([value.appMediaId, value.nextEnabled, value.previousEnabled]);
        if (nextActionsKey === actionsKey) return;
        actionsKey = nextActionsKey;
        for (const action of handlers) {
            const enabled = action !== "nexttrack" && action !== "previoustrack"
                || (action === "nexttrack" ? value.nextEnabled : value.previousEnabled);
            try {
                session.setActionHandler(action, enabled ? (details) => {
                    if (!current || current.appMediaId !== value.appMediaId) return;
                    let event: SystemMediaAction;
                    if (action === "seekto" || action === "seekbackward" || action === "seekforward") {
                        const position = action === "seekto" ? details.seekTime
                            : current.position + (action === "seekbackward" ? -1 : 1) * (details.seekOffset ?? 10);
                        if (typeof position !== "number" || !Number.isFinite(position)) return;
                        event = { action: "seek", position: Math.max(0, current.duration > 0 ? Math.min(current.duration, position) : position) };
                    } else event = { action: action === "nexttrack" ? "next" : action === "previoustrack" ? "previous" : action };
                    void bridge.mediaSessionAction(current.appMediaId, event).catch((error) => logger.logError("System media command failed", error));
                } : null);
            } catch { /* Chromium exposes actions independently on each platform. */ }
        }
    });
    void bridge.mediaSessionReady().catch((error) => logger.logError("System media session initialization failed", error));
    return () => {
        current = null;
        remove();
        clear();
    };
}
