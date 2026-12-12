import { ipcRenderer } from "electron";
import exposeInMainWorld from "@/preload/expose-in-main-world";
import type { INativePlaybackCapabilities, INativePlaybackSnapshot, IPreparePlaybackSource, IPreparedPlaybackSource } from "./common";

import type { ISystemMediaControlsUpdate, SystemMediaAction } from "./system-media-controls";

export const mod = {
    mediaSessionReady: (): Promise<void> => ipcRenderer.invoke("@shared/native-playback/media-session-ready"),
    mediaSessionAction: (sourceId: string, event: SystemMediaAction): Promise<void> => ipcRenderer.invoke("@shared/native-playback/media-session-action", sourceId, event),
    onMediaSession(callback: (value: ISystemMediaControlsUpdate | null) => void) {
        const listener = (_event: Electron.IpcRendererEvent, value: ISystemMediaControlsUpdate | null) => callback(value);
        ipcRenderer.on("@shared/native-playback/media-session", listener);
        return () => ipcRenderer.removeListener("@shared/native-playback/media-session", listener);
    },
    getCapabilities: (): Promise<INativePlaybackCapabilities> => ipcRenderer.invoke("@shared/native-playback/capabilities"),
    prepareSource: (value: IPreparePlaybackSource): Promise<IPreparedPlaybackSource> => ipcRenderer.invoke("@shared/native-playback/prepare-source", value),
    releaseSource: async (sourceId: string): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/release-source", sourceId);
    },
    publishRemoteSnapshot: (value: INativePlaybackSnapshot): Promise<void> => ipcRenderer.invoke("@shared/native-playback/remote-snapshot", value),
    publishSnapshot: async (value: INativePlaybackSnapshot): Promise<void> => {
        await ipcRenderer.invoke("@shared/native-playback/publish-snapshot", value);
    },
    onSnapshot(callback: (snapshot: INativePlaybackSnapshot) => void) {
        const listener = (_event: Electron.IpcRendererEvent, value: INativePlaybackSnapshot) => callback(value);
        ipcRenderer.on("@shared/native-playback/snapshot", listener);
        return () => ipcRenderer.removeListener("@shared/native-playback/snapshot", listener);
    },
};
exposeInMainWorld("@shared/native-playback", mod);
