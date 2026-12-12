import { DownloadState, localPluginName } from "@/common/constant";
import { resolveDownloadExtension } from "@/common/download-extension";
import { IDownloadPostprocessPayload } from "@/common/download-postprocess";
import {
    DownloadMp3Bitrate,
    DownloadTranscodeMode,
    IDownloadTranscodeOptions,
    IDownloadTranscodeResult,
    MAX_NATIVE_TRANSCODE_CONCURRENCY,
    isDownloadMp3Bitrate,
    isDownloadTranscodeMode,
    isTranscodableContainer,
} from "@/common/audio-transcode";
import { toError } from "@/common/error-util";
import {
    getMediaPrimaryKey,
    getQualityOrder,
    isSameMedia,
    setInternalData,
} from "@/common/media-util";
import Store from "@/common/store";
import AppConfig from "@shared/app-config/renderer";
import { getGlobalContext } from "@shared/global-context/renderer";
import logger from "@shared/logger/renderer";
import PluginManager from "@shared/plugin-manager/renderer";
import PQueue from "p-queue";
import { useEffect, useState } from "react";
import {
    addDownloadedMusicToList,
    isDownloaded,
    removeDownloadedMusic,
    setupDownloadedMusicList,
    useDownloaded,
    useDownloadedMusicList,
    blockDownloadedIdentityWrites,
} from "./downloaded-sheet";
import { ee, getDownloadStatusEvent } from "./ee";
import { buildDownloadPostprocessPayload } from "./postprocess";
import { resolveFilePath } from "@/common/path-util";
import {
    buildDownloadFileBaseName,
    DEFAULT_FILE_NAMING_CONFIG,
    type FileNamingPreset,
    type FileNamingType,
} from "@/common/file-naming-formatter";
import nodeRuntime from "@shared/node-runtime/renderer";
import { i18n } from "@shared/i18n/renderer";
import { resolveMediaSourceWithFallback } from "@renderer/core/source-fallback";

interface IDownloadStatus {
    state: DownloadState;
    downloaded?: number;
    total?: number;
    msg?: string;
    speed?: number;
    updatedAt?: number;
    /** Final path when download completes (may be extension-corrected). */
    filePath?: string;
}

export interface IDownloadTaskSnapshot {
    musicItem: IMusic.IMusicItem;
    status: IDownloadStatus;
}

interface IDownloadTaskControl {
    musicItem: IMusic.IMusicItem;
    preferredQuality?: IMusic.IQualityKey;
    batchIndex?: number;
    runId: number;
    /** 运行时崩溃后自动重排的次数，用于封顶避免无限重试。 */
    recoveryCount: number;
    release?: () => void;
}

type IOnStateChangeFunc = (data: IDownloadStatus) => void;

interface IDownloaderWorker {
    downloadFile: (
        taskId: string,
        mediaSource: IMusic.IMusicSource,
        filePath: string,
        onStateChange: IOnStateChangeFunc,
    ) => Promise<void>;
    abortDownload: (taskId: string, removePartial?: boolean) => Promise<void>;
    postprocessDownloadedFile: (
        filePath: string,
        payload?: IDownloadPostprocessPayload | null,
    ) => Promise<void>;
    transcodeDownloadedFile: (
        filePath: string,
        options: IDownloadTranscodeOptions,
    ) => Promise<IDownloadTranscodeResult>;
}

const downloadingMusicStore = new Store<IMusic.IMusicItem[]>([]);
const downloadingTaskStore = new Store<IDownloadTaskSnapshot[]>([]);
const downloadingProgress = new Map<string, IDownloadStatus>();
const taskControls = new Map<string, IDownloadTaskControl>();
const downloadingQueue = new PQueue({ concurrency: 5 });
const downloadFinalizeQueue = new PQueue({
    concurrency: Math.min(
        MAX_NATIVE_TRANSCODE_CONCURRENCY,
        Math.max(1, Math.ceil((navigator.hardwareConcurrency || 1) / 2)),
    ),
});
/** Cover bytes become base64 across IPC; keep those high-memory stages narrow. */
const downloadMetadataQueue = new PQueue({ concurrency: 4 });
const concurrencyLimit = 20;
const maxAutoRecoveryPerTask = 3;
let downloaderWorker: IDownloaderWorker | undefined;
let downloaderWorkerRecovering = false;
let lastDownloadCompletedAt = 0;
let taskStoreSyncQueued = false;
let migrationBlocked = false;

/** Includes paused/error tasks: their queued closures and retry actions retain the old item. */
export function beginDownloadIdentityMigration() {
    // Even an unrelated completion serializes the entire downloaded list from its live cache.
    if (migrationBlocked || taskControls.size
        || downloadingQueue.pending || downloadingQueue.size
        || downloadFinalizeQueue.pending || downloadFinalizeQueue.size
        || downloadMetadataQueue.pending || downloadMetadataQueue.size) {
        throw new Error("plugin_migration_busy");
    }
    blockDownloadedIdentityWrites(true);
    migrationBlocked = true;
    return () => {
        migrationBlocked = false;
        blockDownloadedIdentityWrites(false);
    };
}

function getNextDownloadCompletedAt() {
    const now = Date.now();
    lastDownloadCompletedAt = Math.max(now, lastDownloadCompletedAt + 1);
    return lastDownloadCompletedAt;
}

async function setupDownloader() {
    setupDownloaderWorker();
    await setupDownloadedMusicList();
}

function setupDownloaderWorker() {
    if (downloaderWorker) {
        return;
    }
    downloaderWorker = nodeRuntime as unknown as IDownloaderWorker;
    setDownloadingConcurrency(AppConfig.getConfig("download.concurrency") ?? 5);
}

function recoverDownloaderWorker(reason: unknown) {
    if (downloaderWorkerRecovering) {
        return;
    }
    downloaderWorkerRecovering = true;

    logger.logError(
        "下载 Worker 异常，正在恢复任务",
        reason instanceof ErrorEvent && reason.error instanceof Error
            ? reason.error
            : reason instanceof Error
                ? reason
                : new Error(reason instanceof Event ? reason.type : "worker failure"),
    );
    downloaderWorker = undefined;

    const interruptedTasks = downloadingTaskStore.getValue().filter(
        ({ status }) => status.state === DownloadState.DOWNLOADING,
    );
    const resumableTasks: IDownloadTaskControl[] = [];
    interruptedTasks.forEach(({ musicItem }) => {
        const taskControl = taskControls.get(getMediaPrimaryKey(musicItem));
        if (!taskControl) {
            return;
        }
        taskControl.runId++;
        taskControl.release?.();
        // 运行时反复崩溃时不再无限重排，否则任务会永远停在 WAITING/DOWNLOADING。
        if (taskControl.recoveryCount >= maxAutoRecoveryPerTask) {
            updateTaskStatus(musicItem, {
                state: DownloadState.ERROR,
                msg: "下载运行时多次异常，请稍后重试",
            });
            return;
        }
        taskControl.recoveryCount++;
        resumableTasks.push(taskControl);
        updateTaskStatus(musicItem, { state: DownloadState.WAITING });
    });

    try {
        setupDownloaderWorker();
        resumableTasks.forEach((taskControl) => queueTask(taskControl));
    } catch (error) {
        resumableTasks.forEach((taskControl) => {
            updateTaskStatus(taskControl.musicItem, {
                state: DownloadState.ERROR,
                msg: toError(error).message,
            });
        });
    } finally {
        downloaderWorkerRecovering = false;
    }
}

/**
 * 只有 node runtime 自身不可用（进程退出、超时被 kill、拒绝启动）才需要重排
 * 全部在途任务。单曲失败——无可用音源、插件报错、媒体源校验被拒——必须原地
 * 报 ERROR：否则一首无源的歌会连带重启其他正在下载的任务，而且它自己的
 * runId 会先被 bump，导致 ERROR 永远不上报并无限重排。
 */
function isRuntimeTransportFailure(error: Error) {
    return /^Node runtime\b/.test(error.message)
        || error.message === "Downloader worker is unavailable";
}

function setDownloadingConcurrency(concurrency: number) {
    if (isNaN(concurrency)) {
        return;
    }
    downloadingQueue.concurrency = Math.min(
        concurrency < 1 ? 1 : concurrency,
        concurrencyLimit,
    );
}

function syncTaskStore() {
    downloadingTaskStore.setValue(
        downloadingMusicStore.getValue().flatMap((musicItem) => {
            const status = downloadingProgress.get(getMediaPrimaryKey(musicItem));
            return status ? [{ musicItem, status: { ...status } }] : [];
        }),
    );
}

/** Collapse all status mutations from one IPC batch into one array clone/render. */
function scheduleTaskStoreSync() {
    if (taskStoreSyncQueued) {
        return;
    }
    taskStoreSyncQueued = true;
    queueMicrotask(() => {
        taskStoreSyncQueued = false;
        syncTaskStore();
    });
}

function updateTaskStatus(
    musicItem: IMusic.IMusicItem,
    nextStatus: IDownloadStatus,
) {
    const taskId = getMediaPrimaryKey(musicItem);
    const previousStatus = downloadingProgress.get(taskId);
    const updatedAt = Date.now();
    let speed = nextStatus.speed;

    if (
        nextStatus.state === DownloadState.DOWNLOADING
        && nextStatus.downloaded !== undefined
        && previousStatus?.downloaded !== undefined
        && previousStatus.updatedAt
        && nextStatus.downloaded >= previousStatus.downloaded
    ) {
        const elapsed = (updatedAt - previousStatus.updatedAt) / 1000;
        if (elapsed > 0) {
            speed = (nextStatus.downloaded - previousStatus.downloaded) / elapsed;
        }
    }

    const status = { ...nextStatus, speed, updatedAt };
    downloadingProgress.set(taskId, status);
    ee.emit(getDownloadStatusEvent(taskId), status);
    scheduleTaskStoreSync();
}

function clearTaskStatus(musicItem: IMusic.IMusicItem) {
    const taskId = getMediaPrimaryKey(musicItem);
    downloadingProgress.delete(taskId);
    ee.emit(getDownloadStatusEvent(taskId), null);
}

function finishTask(musicItem: IMusic.IMusicItem) {
    const taskId = getMediaPrimaryKey(musicItem);
    const taskControl = taskControls.get(taskId);
    taskControl?.release?.();
    taskControls.delete(taskId);
    clearTaskStatus(musicItem);
    downloadingMusicStore.setValue((previous) =>
        previous.filter((item) => !isSameMedia(item, musicItem)),
    );
    scheduleTaskStoreSync();
}

function queueTask(taskControl: IDownloadTaskControl) {
    const runId = ++taskControl.runId;
    updateTaskStatus(taskControl.musicItem, { state: DownloadState.WAITING });
    void downloadingQueue.add(() => runTask(taskControl, runId));
}

async function runTask(taskControl: IDownloadTaskControl, runId: number) {
    const taskId = getMediaPrimaryKey(taskControl.musicItem);
    const status = downloadingProgress.get(taskId);
    if (
        taskControls.get(taskId)?.runId !== runId
        || status?.state !== DownloadState.WAITING
    ) {
        return;
    }

    updateTaskStatus(taskControl.musicItem, { state: DownloadState.DOWNLOADING });
    await new Promise<void>((resolve) => {
        let released = false;
        taskControl.release = () => {
            if (!released) {
                released = true;
                resolve();
            }
        };

        void downloadMusicImpl(
            taskId,
            taskControl.musicItem,
            taskControl.preferredQuality,
            taskControl.batchIndex,
            () => taskControls.get(taskId)?.runId !== runId,
            () => taskControl.release?.(),
            (stateData) => handleTaskState(taskControl, runId, stateData),
        );
    });
    taskControl.release = undefined;
}

function handleTaskState(
    taskControl: IDownloadTaskControl,
    runId: number,
    stateData: IDownloadStatus,
) {
    const taskId = getMediaPrimaryKey(taskControl.musicItem);
    if (taskControls.get(taskId)?.runId !== runId) {
        return;
    }

    if (stateData.state === DownloadState.DONE) {
        finishTask(taskControl.musicItem);
        return;
    }

    updateTaskStatus(taskControl.musicItem, stateData);
    if (stateData.state === DownloadState.ERROR) {
        taskControl.release?.();
    }
}

async function startDownload(
    musicItems: IMusic.IMusicItem | IMusic.IMusicItem[],
    preferredQuality?: IMusic.IQualityKey,
) {
    if (migrationBlocked) {
        throw new Error("plugin_migration_busy");
    }
    if (!downloaderWorker) {
        setupDownloaderWorker();
    }

    const candidates = Array.isArray(musicItems) ? musicItems : [musicItems];
    const seenTaskIds = new Set<string>();
    const isBatch = Array.isArray(musicItems) && candidates.length > 1;
    const validEntries = candidates.map((musicItem, index) => ({
        musicItem,
        batchIndex: index + 1,
    })).filter(({ musicItem }) => {
        const taskId = getMediaPrimaryKey(musicItem);
        const isValid = !seenTaskIds.has(taskId)
            && !isDownloaded(musicItem)
            && musicItem.platform !== localPluginName
            && !taskControls.has(taskId);
        seenTaskIds.add(taskId);
        return isValid;
    });
    const validMusicItems = validEntries.map(({ musicItem }) => musicItem);

    if (!validMusicItems.length) {
        return;
    }

    downloadingMusicStore.setValue((previous) => [...previous, ...validMusicItems]);
    validEntries.forEach(({ musicItem, batchIndex }) => {
        const taskId = getMediaPrimaryKey(musicItem);
        const taskControl = {
            musicItem,
            preferredQuality,
            batchIndex: isBatch ? batchIndex : undefined,
            runId: 0,
            recoveryCount: 0,
        };
        taskControls.set(taskId, taskControl);
        queueTask(taskControl);
    });
}

async function setTaskPaused(musicItem: IMusic.IMusicItem) {
    const taskId = getMediaPrimaryKey(musicItem);
    const taskControl = taskControls.get(taskId);
    const status = downloadingProgress.get(taskId);
    if (
        !taskControl
        || !status
        || ![DownloadState.WAITING, DownloadState.DOWNLOADING].includes(status.state)
    ) {
        return;
    }

    taskControl.runId++;
    taskControl.release?.();
    await downloaderWorker?.abortDownload(taskId, false).catch(() => undefined);
    updateTaskStatus(musicItem, {
        ...status,
        state: DownloadState.PAUSED,
        speed: 0,
    });
}

function resumeTask(musicItem: IMusic.IMusicItem) {
    if (migrationBlocked) {
        return;
    }
    const taskId = getMediaPrimaryKey(musicItem);
    const taskControl = taskControls.get(taskId);
    const status = downloadingProgress.get(taskId);
    if (
        !taskControl
        || !status
        || ![DownloadState.PAUSED, DownloadState.ERROR].includes(status.state)
    ) {
        return;
    }
    // 用户手动重试重新给足自动恢复额度。
    taskControl.recoveryCount = 0;
    queueTask(taskControl);
}

async function removeTask(musicItem: IMusic.IMusicItem) {
    const taskId = getMediaPrimaryKey(musicItem);
    const taskControl = taskControls.get(taskId);
    if (!taskControl) {
        return;
    }

    taskControl.runId++;
    taskControl.release?.();
    taskControls.delete(taskId);
    clearTaskStatus(musicItem);
    downloadingMusicStore.setValue((previous) =>
        previous.filter((item) => !isSameMedia(item, musicItem)),
    );
    scheduleTaskStoreSync();
    await downloaderWorker?.abortDownload(taskId).catch(() => undefined);
}

async function removeTasks(musicItems: IMusic.IMusicItem[]) {
    const removedTaskIds = new Set<string>();
    const errors: unknown[] = [];
    for (const musicItem of musicItems) {
        const taskId = getMediaPrimaryKey(musicItem);
        const taskControl = taskControls.get(taskId);
        if (!taskControl) {
            continue;
        }

        try {
            taskControl.runId++;
            taskControl.release?.();
            taskControls.delete(taskId);
            clearTaskStatus(musicItem);
            removedTaskIds.add(taskId);
        } catch (error) {
            // Other tasks must still be removed, as with independent removeTask calls.
            errors.push(error);
        }
    }
    if (removedTaskIds.size) {
        downloadingMusicStore.setValue((previous) =>
            previous.filter((item) => !removedTaskIds.has(getMediaPrimaryKey(item))),
        );
        scheduleTaskStoreSync();
    }

    const aborts = [...removedTaskIds].map((taskId) =>
        downloaderWorker?.abortDownload(taskId).catch(() => undefined));
    await Promise.all(aborts);
    if (errors.length) {
        throw errors[0];
    }
}

async function pauseAllTasks() {
    const activeTasks = downloadingTaskStore.getValue().filter(({ status }) =>
        [DownloadState.WAITING, DownloadState.DOWNLOADING].includes(status.state),
    );
    await Promise.all(activeTasks.map(({ musicItem }) => setTaskPaused(musicItem)));
}

function resumeAllTasks() {
    downloadingTaskStore.getValue().forEach(({ musicItem, status }) => {
        if (status.state === DownloadState.PAUSED) {
            resumeTask(musicItem);
        }
    });
}

function retryFailedTasks() {
    downloadingTaskStore.getValue().forEach(({ musicItem, status }) => {
        if (status.state === DownloadState.ERROR) {
            resumeTask(musicItem);
        }
    });
}

async function clearTasks(states?: DownloadState[]) {
    const targets = downloadingTaskStore.getValue().filter(({ status }) =>
        !states || states.includes(status.state),
    );
    await removeTasks(targets.map(({ musicItem }) => musicItem));
}

async function downloadMusicImpl(
    taskId: string,
    musicItem: IMusic.IMusicItem,
    preferredQuality: IMusic.IQualityKey | undefined,
    batchIndex: number | undefined,
    isCancelled: () => boolean,
    onDownloadComplete: () => void,
    onStateChange: IOnStateChangeFunc,
) {
    const [defaultQuality, whenQualityMissing] = [
        preferredQuality ?? AppConfig.getConfig("download.defaultQuality") ?? "128k",
        AppConfig.getConfig("download.whenQualityMissing") ?? "lower",
    ];
    const qualityOrder = PluginManager.filterMediaQualityOrder(
        musicItem,
        getQualityOrder(defaultQuality, whenQualityMissing),
    );
    let mediaSource: IPlugin.IMediaSourceResult | null = null;
    let realQuality: IMusic.IQualityKey = qualityOrder[0] ?? defaultQuality;

    // Surface progress immediately — getMediaSource can take several seconds
    // before the first network byte arrives.
    onStateChange({
        state: DownloadState.DOWNLOADING,
        downloaded: 0,
        total: 0,
        msg: "获取音源…",
    });

    // Same entry as track-player: try the current plugin, then the configured
    // download priority list and finally the remaining enabled plugins.
    const resolved = await resolveMediaSourceWithFallback({
        musicItem,
        qualityOrder,
        mode: "download",
        isCancelled,
    });
    if (resolved) {
        mediaSource = resolved.mediaSource;
        realQuality = resolved.quality;
    }

    if (isCancelled()) {
        return;
    }

    const worker = downloaderWorker;
    try {
        if (!mediaSource?.url) {
            throw new Error("Invalid Source");
        }
        // Extension rules mirror MusicFree prepareDownloadSource:
        // luna/cek → m4a; mflac/mgg/mmp4 → decrypted ext; else URL ext; else quality.
        const ext = resolveDownloadExtension(mediaSource.url, realQuality, {
            hasCencCek: Boolean(
                (mediaSource as IPlugin.IMediaSourceResult).cek
                || /\/l\/[a-f0-9]+(\.m4a)?$/i.test(mediaSource.url.split(/[?#]/)[0]),
            ),
        });
        const downloadBasePath = AppConfig.getConfig("download.path")
            ?? getGlobalContext().appPath.downloads;
        const fileNamingType = AppConfig.getConfig("download.fileNamingType")
            ?? DEFAULT_FILE_NAMING_CONFIG.type;
        const fileNamingPreset = AppConfig.getConfig("download.fileNamingPreset")
            ?? DEFAULT_FILE_NAMING_CONFIG.preset;
        const fileName = buildDownloadFileBaseName(
            musicItem,
            {
                type: fileNamingType as FileNamingType,
                preset: fileNamingPreset as FileNamingPreset,
                custom: AppConfig.getConfig("download.fileNamingCustom")
                    ?? DEFAULT_FILE_NAMING_CONFIG.custom,
                maxLength: AppConfig.getConfig("download.fileNamingMaxLength")
                    ?? DEFAULT_FILE_NAMING_CONFIG.maxLength,
                keepExtension: true,
                batchIndexFormat: AppConfig.getConfig("download.fileNamingBatchIndexFormat")
                    ?? DEFAULT_FILE_NAMING_CONFIG.batchIndexFormat,
            },
            realQuality,
            batchIndex,
        );
        const downloadPath = resolveFilePath(downloadBasePath, `./${fileName}.${ext}`);

        if (!worker) {
            throw new Error("Downloader worker is unavailable");
        }
        let finalizeStarted = false;
        await worker.downloadFile(
            taskId,
            mediaSource,
            downloadPath,
            (dataState) => {
                if (isCancelled()) {
                    return;
                }
                if (dataState.state !== DownloadState.DONE) {
                    onStateChange(dataState);
                    return;
                }
                // DONE may arrive both from progress events and from the RPC
                // result fallback — only finalize once.
                if (finalizeStarted) {
                    return;
                }
                finalizeStarted = true;
                // The media file is fully verified and atomically finalized.
                // Release the network slot before CPU/disk postprocessing so a
                // batch of M4A conversions cannot stall subsequent downloads.
                onDownloadComplete();
                const finalPath = dataState.filePath || downloadPath;
                void downloadFinalizeQueue.add(() => finalizeDownloadedMusic(
                    musicItem,
                    finalPath,
                    realQuality,
                    onStateChange,
                ))
                    .then((completedPath) => onStateChange({
                        ...dataState,
                        filePath: completedPath,
                    }))
                    .catch((error) => {
                        logger.logError("下载收尾失败", toError(error), {
                            musicItem: {
                                id: musicItem.id,
                                platform: musicItem.platform,
                                title: musicItem.title,
                            },
                            downloadPath: finalPath,
                        });
                        onStateChange({
                            state: DownloadState.ERROR,
                            msg: toError(error).message,
                        });
                    });
            },
        );
    } catch (error) {
        if (worker === downloaderWorker && isRuntimeTransportFailure(toError(error))) {
            recoverDownloaderWorker(toError(error));
        }
        if (!isCancelled()) {
            const err = toError(error);
            logger.logError("下载失败", err, {
                musicItem: {
                    id: musicItem.id,
                    platform: musicItem.platform,
                    title: musicItem.title,
                    artist: musicItem.artist,
                },
            });
            onStateChange({
                state: DownloadState.ERROR,
                msg: err.message,
            });
        }
    }
}

async function finalizeDownloadedMusic(
    musicItem: IMusic.IMusicItem,
    downloadPath: string,
    realQuality: IMusic.IQualityKey,
    onStateChange: IOnStateChangeFunc,
) {
    const finalPath = await transcodeDownloadedMusic(
        musicItem,
        downloadPath,
        onStateChange,
    );
    const downloadedMusic = setInternalData<IMusic.IMusicItemInternalData>(
        musicItem as any,
        "downloadData",
        {
            path: finalPath,
            quality: realQuality,
            completedAt: getNextDownloadCompletedAt(),
        },
        true,
    ) as IMusic.IMusicItem;

    await downloadMetadataQueue.add(async () => {
        const payload = await buildDownloadPostprocessPayload(musicItem);
        if (payload) {
            const worker = downloaderWorker;
            if (!worker) {
                throw new Error("Downloader worker is unavailable");
            }
            try {
                await worker.postprocessDownloadedFile(finalPath, payload);
            } catch (error) {
                logger.logError("下载后写入标签失败", error as Error, {
                    musicItem: {
                        id: musicItem.id,
                        platform: musicItem.platform,
                        title: musicItem.title,
                        artist: musicItem.artist,
                    },
                    downloadPath: finalPath,
                });
                // Metadata write is part of a successful download when enabled.
                if (payload.options.writeMetadata) {
                    throw error;
                }
            }
        }
    });

    await addDownloadedMusicToList(downloadedMusic);
    return finalPath;
}

function resolveTranscodeOptions(): IDownloadTranscodeOptions {
    const mode = AppConfig.getConfig("download.transcodeMode");
    const mp3Bitrate = AppConfig.getConfig("download.transcodeMp3Bitrate");
    return {
        mode: isDownloadTranscodeMode(mode) ? mode : "off",
        mp3Bitrate: isDownloadMp3Bitrate(mp3Bitrate)
            ? mp3Bitrate
            : ("320k" satisfies DownloadMp3Bitrate),
        // The converted file replaces the download; keeping both would double
        // disk usage and make the local library scan see each track twice.
        deleteSource: true,
    };
}

/**
 * Unwrap MP4/M4A containers into MP3 / FLAC when the user opted in.
 *
 * The downloaded media is already complete and valid at this point, so a
 * failed conversion is logged and the original file is kept — it must never
 * turn a finished download into a failed one.
 */
async function transcodeDownloadedMusic(
    musicItem: IMusic.IMusicItem,
    downloadPath: string,
    onStateChange: IOnStateChangeFunc,
) {
    const options = resolveTranscodeOptions();
    if (
        (options.mode satisfies DownloadTranscodeMode) !== "auto"
        || !isTranscodableContainer(downloadPath)
    ) {
        return downloadPath;
    }

    const worker = downloaderWorker;
    if (!worker) {
        return downloadPath;
    }

    // Probing + encoding takes seconds; the row would otherwise sit at 100%
    // with no explanation. `total: 0` is what the download list renders as a
    // status message instead of a progress bar.
    onStateChange({
        state: DownloadState.DOWNLOADING,
        downloaded: 0,
        total: 0,
        msg: i18n.t("download_page.transcoding"),
    });

    try {
        const result = await worker.transcodeDownloadedFile(downloadPath, options);
        if (result.error) {
            logger.logError("下载转码失败", new Error(result.error), {
                musicItem: {
                    id: musicItem.id,
                    platform: musicItem.platform,
                    title: musicItem.title,
                },
                downloadPath,
                codecName: result.codecName,
            });
        }
        return result.filePath || downloadPath;
    } catch (error) {
        logger.logError("下载转码调用失败", toError(error), {
            musicItem: {
                id: musicItem.id,
                platform: musicItem.platform,
                title: musicItem.title,
            },
            downloadPath,
        });
        return downloadPath;
    }
}

function useDownloadStatus(musicItem: IMusic.IMusicItem) {
    const [downloadStatus, setDownloadStatus] = useState<IDownloadStatus | null>(null);
    const taskId = getMediaPrimaryKey(musicItem);

    useEffect(() => {
        setDownloadStatus(downloadingProgress.get(taskId) || null);
        const updateStatus = (status: IDownloadStatus | null) => {
            setDownloadStatus(status);
        };
        const event = getDownloadStatusEvent(taskId);
        ee.on(event, updateStatus);
        return () => {
            ee.off(event, updateStatus);
        };
    }, [taskId]);

    return downloadStatus;
}

function useDownloadState(musicItem: IMusic.IMusicItem) {
    const musicStatus = useDownloadStatus(musicItem);
    const downloaded = useDownloaded(musicItem);
    return musicStatus?.state || (downloaded ? DownloadState.DONE : DownloadState.NONE);
}

const Downloader = {
    setupDownloader,
    startDownload,
    pauseTask: setTaskPaused,
    resumeTask,
    retryTask: resumeTask,
    removeTask,
    pauseAllTasks,
    resumeAllTasks,
    retryFailedTasks,
    clearAllTasks: () => clearTasks(),
    clearFailedTasks: () => clearTasks([DownloadState.ERROR]),
    useDownloadStatus,
    useDownloadingMusicList: downloadingMusicStore.useValue,
    useDownloadingTaskList: downloadingTaskStore.useValue,
    useDownloaded,
    isDownloaded,
    useDownloadedMusicList,
    removeDownloadedMusic,
    setDownloadingConcurrency,
    useDownloadState,
};

export default Downloader;
