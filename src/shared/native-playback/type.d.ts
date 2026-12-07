import type { INativeVideoFrame } from "./video-frame";
import type {
    INativeAudioOutputDevice,
    INativePlaybackCapabilities,
    INativePlaybackSnapshot,
    INativeVideoEvent,
    INativeVideoOpenRequest,
    INativeVideoSourceSelect,
    INativeVideoSourcesUpdate,
    INativeVideoSurfaceUpdate,
    NativePlaybackCommand,
    NativeVideoCommand,
} from "./common";

export interface IMod {
    getCapabilities: () => Promise<INativePlaybackCapabilities>;
    listAudioDevices: () => Promise<INativeAudioOutputDevice[]>;
    command: (value: NativePlaybackCommand) => Promise<void>;
    onSnapshot: (callback: (snapshot: INativePlaybackSnapshot) => void) => () => void;
    prepareVideoOverlay: (sourceId: string) => Promise<void>;
    openVideo: (value: INativeVideoOpenRequest) => Promise<void>;
    updateVideoSources: (value: INativeVideoSourcesUpdate) => Promise<void>;
    selectVideoSource: (value: INativeVideoSourceSelect) => Promise<void>;
    videoCommand: (value: NativeVideoCommand) => Promise<void>;
    updateVideoSurface: (value: INativeVideoSurfaceUpdate) => Promise<void>;
    closeVideo: (sourceId: string) => Promise<void>;
    onVideoEvent: (callback: (event: INativeVideoEvent) => void) => () => void;
    onVideoFrame: (callback: (frame: INativeVideoFrame) => void) => () => void;
    acknowledgeVideoFrame: (sourceId: string, frameId: number) => void;
}
