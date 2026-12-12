import { ipcRenderer } from "electron";
import exposeInMainWorld from "@/preload/expose-in-main-world";
import type {
    INativePlaybackSnapshot,
    IPreparePlaybackSource,
    IPreparedPlaybackSource,
    IVideoPlaybackSession,
    NativeVideoCommand,
    IPrepareVideoSource,
    IPreparedVideoSource,
    IVideoClockUpdate,
} from "./common";

import type { ISystemMediaControlsUpdate, SystemMediaAction } from "./system-media-controls";

export const mod = {
    mediaSessionReady: (): Promise<void> => ipcRenderer.invoke("@shared/native-playback/media-session-ready"),
    mediaSessionAction: (sourceId: string, event: SystemMediaAction): Promise<void> => ipcRenderer.invoke("@shared/native-playback/media-session-action", sourceId, event),
    onMediaSession(callback: (value: ISystemMediaControlsUpdate | null) => void) {
        const listener = (_event: Electron.IpcRendererEvent, value: ISystemMediaControlsUpdate | null) => callback(value);
        ipcRenderer.on("@shared/native-playback/media-session", listener);
        return () => ipcRenderer.removeListener("@shared/native-playback/media-session", listener);
    },
    prepareVideo: (value: IPrepareVideoSource): Promise<IPreparedVideoSource> => ipcRenderer.invoke("@shared/native-playback/prepare-video", value),
    updateVideoClock: (value: IVideoClockUpdate): Promise<void> => ipcRenderer.invoke("@shared/native-playback/update-video-clock", value),
    releaseVideo: (sourceId: string): Promise<void> => ipcRenderer.invoke("@shared/native-playback/release-video", sourceId),
    prepareSource: (value: IPreparePlaybackSource): Promise<IPreparedPlaybackSource> => ipcRenderer.invoke("@shared/native-playback/prepare-source", value),
    releaseSource: async (sourceId: string): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/release-source", sourceId);
    },
    beginVideoSession: async (value: IVideoPlaybackSession): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/begin-video-session", value);
    },
    endVideoSession: async (sourceId: string): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/end-video-session", sourceId);
    },
    publishVideoSnapshot: async (value: INativePlaybackSnapshot): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/publish-video-snapshot", value);
    },
    onVideoCommand(callback: (command: NativeVideoCommand) => void) {
        const listener = (_event: Electron.IpcRendererEvent, value: NativeVideoCommand) => callback(value);
        ipcRenderer.on("@shared/native-playback/video-command", listener);
        return () => ipcRenderer.removeListener("@shared/native-playback/video-command", listener);
    },
};
exposeInMainWorld("@shared/native-playback", mod);
