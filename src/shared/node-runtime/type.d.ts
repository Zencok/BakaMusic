import type {
    DownloadCoverImageMode,
    IDownloadCoverImage,
    IDownloadPostprocessPayload,
} from "@/common/download-postprocess";
import type {
    IDownloadTranscodeOptions,
    IDownloadTranscodeResult,
} from "@/common/audio-transcode";
import type { DownloadState } from "@/common/constant";

export interface IMod {
    downloadFile: (
        taskId: string,
        mediaSource: IMusic.IMusicSource,
        filePath: string,
        onStateChange: (state: {
            state: DownloadState;
            downloaded?: number;
            total?: number;
            msg?: string;
            filePath?: string;
        }) => void,
    ) => Promise<void>;
    probeMediaSize: (mediaSource: IMusic.IMusicSource) => Promise<number | null>;
    abortDownload: (taskId: string, removePartial?: boolean) => Promise<void>;
    postprocessDownloadedFile: (payload: IDownloadPostprocessPayload) => Promise<void>;
    transcodeDownloadedFile: (options: IDownloadTranscodeOptions) => Promise<IDownloadTranscodeResult>;
    fetchCoverImage: (url: string, mode?: DownloadCoverImageMode) => Promise<IDownloadCoverImage>;
    overwriteEmbeddedLyric: (filePath: string, lyricContent: string) => Promise<void>;
    warmUp: () => Promise<void>;
    setupWatcher: (initPaths?: string[], knownPaths?: string[]) => Promise<void>;
    closeWatcher: () => Promise<void>;
    changeWatchPath: (addPaths?: string[], removePaths?: string[]) => Promise<void>;
    scanDirectories: (initPaths?: string[], knownPaths?: string[]) => Promise<IMusic.IMusicItem[]>;
    onWatcherAdd: (callback: (musicItems: unknown[]) => void) => void;
    onWatcherRemove: (callback: (filePaths: string[]) => void) => void;
}
