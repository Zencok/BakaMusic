import { CurrentTime, ErrorReason, ICurrentLyric, PlayerEvents } from "./enum";
import shuffle from "lodash.shuffle";
import {
    addSortProperty,
    getMediaPrimaryKey,
    getInternalData,
    getQualityOrder,
    isSameMedia,
    sortByTimestampAndIndex,
} from "@/common/media-util";
import { isPlaybackActive, PlayerState, RepeatMode, sortIndexSymbol, timeStampSymbol } from "@/common/constant";
import LyricParser, { IParsedLrcItem } from "@/renderer/utils/lyric-parser";
import {
    getUserPreference,
    getUserPreferenceIDB,
    removeUserPreference,
    setUserPreference,
    setUserPreferenceIDB,
    setUserPreferenceChecked,
} from "@/renderer/utils/user-perference";
import AppConfig from "@shared/app-config/renderer";
import { createIndexMap, IIndexMap } from "@/common/index-map";
import _trackPlayerStore from "./store";
import EventEmitter from "eventemitter3";
import { IAudioController } from "@/types/audio-controller";
import LibmpvAudioController from "@renderer/core/track-player/controller/libmpv-audio-controller";
import DlnaAudioController from "./controller/dlna-audio-controller";
import { dlnaDeviceStore } from "./dlna-store";
import type { DlnaDevice } from "@shared/dlna/common";
import logger from "@shared/logger/renderer";
import voidCallback from "@/common/void-callback";
import { toast } from "react-toastify";
import { delay } from "@/common/time-util";
import { createUniqueMap } from "@/common/unique-map";
import { getLinkedLyric } from "@renderer/core/link-lyric";
import { fsUtil } from "@shared/utils/renderer";
import PluginManager from "@shared/plugin-manager/renderer";
import nativePlayback from "@shared/native-playback/renderer";
import isLocalMusic from "@/renderer/utils/is-local-music";
import {
    recordListeningDuration,
    recordPlayback,
} from "@renderer/core/listening-statistics";
import {
    getActualListeningSeconds,
    getListeningStatisticsKey,
} from "@renderer/core/listening-statistics/model";
import { toError } from "@/common/error-util";
import {
    bindMediaToPlugin,
    buildPlayByIdMusicItem,
    createMusicIdentifierBase,
    extractLocalTrackPath,
    getPrefetchedMediaSource,
    invalidatePrefetchedMediaSources,
    getMediaPluginDelegate,
    matchesMusicIdentifier,
    normalizeNativeSourceUrl,
    IPluginDelegateReference,
} from "./plugin-media";
import { shouldPersistPlaybackProgress } from "./progress-persistence";
import { resolveMediaSourceWithFallback } from "@renderer/core/source-fallback";

PluginManager.onPluginsChanged(invalidatePrefetchedMediaSources);

const PROGRESS_PERSIST_INTERVAL_MS = 3_000;
const MAX_LYRIC_OFFSET_SECONDS = 3_600;

function normalizeLyricOffset(value: unknown) {
    return typeof value === "number" && Number.isFinite(value)
        ? Math.max(-MAX_LYRIC_OFFSET_SECONDS, Math.min(MAX_LYRIC_OFFSET_SECONDS, value))
        : 0;
}

/** 同一次设备拔出会同时产生错误和列表变化，这段时间内只处理一次。 */
const AUDIO_DEVICE_LOSS_GUARD_MS = 5_000;
/** 独占格式/端点协商失败后改用共享模式，避免同一音源反复重载。 */
const WASAPI_EXCLUSIVE_INIT_ERROR =
    /AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED|AUDCLNT_E_ENDPOINT_CREATE_FAILED/i;

const {
    musicQueueStore,
    currentMusicStore,
    currentLyricStore,
    repeatModeStore,
    progressStore,
    playerStateStore,
    currentVolumeStore,
    isMuteStore,
    lastVolumeStore,
    currentSpeedStore,
    currentPitchStore,
    currentQualityStore,
    resetProgress,
} = _trackPlayerStore;


interface InternalPlayerEvents {
    [PlayerEvents.RepeatModeChanged]: (repeatMode: RepeatMode) => void;
    [PlayerEvents.MusicChanged]: (musicItem: IMusic.IMusicItem | null) => void;
    [PlayerEvents.LyricChanged]: (parser: LyricParser | null) => void;
    [PlayerEvents.CurrentLyricChanged]: (lyric: IParsedLrcItem | null) => void;
    [PlayerEvents.Error]: (errorMusicItem: IMusic.IMusicItem | null, reason: any) => void;
    [PlayerEvents.ProgressChanged]: (progress: CurrentTime) => void;
    [PlayerEvents.StateChanged]: (state: PlayerState) => void;
}

interface IPlayOptions {
    refreshSource?: boolean;
    restartOnSameMedia?: boolean;
    seekTo?: number;
    quality?: IMusic.IQualityKey;
}

interface ITrackOptions {
    seekTo?: number;
    // 自动播放
    autoPlay?: boolean;
}

interface IListeningProgressAnchor {
    musicKey: string;
    currentTime: number;
    observedAt: number;
}

class TrackPlayer {
    get currentMusic() {
        return currentMusicStore.getValue();
    }

    // 只有基础信息
    get currentMusicBasicInfo() {
        const currentMusic = this.currentMusic;
        if (!currentMusic) {
            return null;
        }

        return {
            platform: currentMusic.platform,
            title: currentMusic.title,
            artist: currentMusic.artist,
            id: currentMusic.id,
            album: currentMusic.album,
            artwork: currentMusic.artwork,
        } as IMusic.IMusicItem;
    }

    get progress() {
        return progressStore.getValue();
    }

    get playerState() {
        return playerStateStore.getValue();
    }

    get repeatMode() {
        return repeatModeStore.getValue();
    }

    get currentQuality() {
        return currentQualityStore.getValue();
    }

    get speed() {
        return currentSpeedStore.getValue();
    }

    get pitch() {
        return currentPitchStore.getValue();
    }

    get volume() {
        return currentVolumeStore.getValue();
    }

    get isMute() {
        return isMuteStore.getValue();
    }

    get lastVolume() {
        return lastVolumeStore.getValue();
    }

    get lyric() {
        return currentLyricStore.getValue();
    }

    get musicQueue() {
        return musicQueueStore.getValue();
    }

    get isEmpty() {
        return this.musicQueue.length <= 0;
    }

    private indexMap: IIndexMap;

    private currentIndex = -1;
    private pluginMigrationActive = false;
    private pluginMigrationRevision = 0;

    private audioController: IAudioController;
    private switchingOutput = false;
    private localPlaybackRate: { speed: number; pitch: number } | null = null;

    private ee: EventEmitter<InternalPlayerEvents>;

    private listeningProgressAnchor: IListeningProgressAnchor | null = null;

    private lastProgressPersistedAt = Number.NEGATIVE_INFINITY;

    private pendingProgressTime: number | null = null;

    private videoSuspension: {
        musicItem: IMusic.IMusicItem | null;
        currentTime: number;
    } | null = null;

    private mediaLoadGeneration = 0;

    private mediaLoadAbortController: AbortController | null = null;

    private lyricLoadGeneration = 0;

    private lyricLoadAbortController: AbortController | null = null;

    private consecutiveErrorSkips = 0;

    private autoSkippingOnError = false;

    /** 用户选择的输出设备（空字符串表示跟随系统默认）。 */
    private preferredSinkId = "";

    /** 首选设备消失后是否已临时回落到系统默认输出。 */
    private sinkFallbackActive = false;

    /** 上次应用设备移除策略的时间，用于合并同一次拔出产生的多个信号。 */
    private audioDeviceLossAt = Number.NEGATIVE_INFINITY;

    /** 上次因设备丢失自动重载音源的时间，用于避免回落后仍失败时反复重载。 */
    private audioDeviceReloadAt = Number.NEGATIVE_INFINITY;

    constructor() {
        this.indexMap = createIndexMap();
        this.ee = new EventEmitter();
        this.audioController = new LibmpvAudioController();
    }

    private beginMediaLoad() {
        this.mediaLoadAbortController?.abort();
        const controller = new AbortController();
        if (this.pluginMigrationActive) {
            controller.abort();
        }
        this.mediaLoadAbortController = controller;
        return {
            generation: ++this.mediaLoadGeneration,
            signal: controller.signal,
        };
    }

    private cancelMediaLoad() {
        this.mediaLoadAbortController?.abort();
        this.mediaLoadAbortController = null;
        this.mediaLoadGeneration++;
    }

    private isCurrentMediaLoad(generation: number, signal: AbortSignal) {
        return generation === this.mediaLoadGeneration && !signal.aborted;
    }

    private beginLyricLoad() {
        this.lyricLoadAbortController?.abort();
        const controller = new AbortController();
        if (this.pluginMigrationActive) {
            controller.abort();
        }
        this.lyricLoadAbortController = controller;
        return {
            generation: ++this.lyricLoadGeneration,
            signal: controller.signal,
        };
    }

    private cancelLyricLoad() {
        this.lyricLoadAbortController?.abort();
        this.lyricLoadAbortController = null;
        this.lyricLoadGeneration++;
    }

    private isCurrentLyricLoad(generation: number, signal: AbortSignal) {
        return generation === this.lyricLoadGeneration && !signal.aborted;
    }

    private withAbort<T>(promise: PromiseLike<T>, signal: AbortSignal): Promise<T> {
        if (signal.aborted) {
            return Promise.reject(signal.reason);
        }

        return new Promise<T>((resolve, reject) => {
            const abort = () => {
                cleanup();
                reject(signal.reason ?? new DOMException("Load aborted", "AbortError"));
            };
            const cleanup = () => signal.removeEventListener("abort", abort);
            signal.addEventListener("abort", abort, { once: true });
            Promise.resolve(promise).then(
                (value) => {
                    cleanup();
                    if (signal.aborted) {
                        reject(signal.reason ?? new DOMException("Load aborted", "AbortError"));
                    } else {
                        resolve(value);
                    }
                },
                (error) => {
                    cleanup();
                    reject(error);
                },
            );
        });
    }

    on<T extends keyof InternalPlayerEvents>(event: T, callback: InternalPlayerEvents[T]) {
        this.ee.on(event, callback as any);
    }

    off<T extends keyof InternalPlayerEvents>(event: T, callback: InternalPlayerEvents[T]) {
        this.ee.off(event, callback as any);
    }

    private normalizeVolume(volume: number) {
        const safeVolume = Number.isFinite(volume) ? volume : 0;
        return Math.round(Math.max(0, Math.min(1, safeVolume)) * 100) / 100;
    }

    private setMuteState(isMute: boolean) {
        isMuteStore.setValue(isMute);
        setUserPreference("mute", isMute);
    }

    private setLastVolume(volume: number) {
        const v = this.normalizeVolume(volume);
        lastVolumeStore.setValue(v);
        setUserPreference("lastVolume", v);
    }

    private setupEvents() {
        this.ee.on(PlayerEvents.Error, async (errorMusicItem) => {
            // config
            const needSkip = AppConfig.getConfig("playMusic.playError") === "skip";

            this.resetProgress();
            this.consecutiveErrorSkips += 1;
            const queueLength = this.musicQueue.length;
            if (
                errorMusicItem
                && queueLength > 1
                && needSkip
                && this.consecutiveErrorSkips < queueLength
            ) {
                await delay(500);
                if (this.isCurrentMusic(errorMusicItem)) {
                    this.autoSkippingOnError = true;
                    try {
                        this.skipToNext();
                    } finally {
                        this.autoSkippingOnError = false;
                    }
                }
            }
        });

        navigator.mediaSession.setActionHandler("nexttrack", () => {
            this.skipToNext();
        });

        navigator.mediaSession.setActionHandler("previoustrack", () => {
            this.skipToPrev();
        });
    }


    private createAudioController(audioController: IAudioController = new LibmpvAudioController()) {
        // 播放结束
        audioController.onEnded = () => {
            this.resetProgress();

            switch (this.repeatMode) {
                case RepeatMode.Queue:
                case RepeatMode.Shuffle: {
                    this.skipToNext();
                    break;
                }
                case RepeatMode.Loop: {
                    this.playIndex(this.currentIndex, {
                        restartOnSameMedia: true,
                    });
                }
            }
        };
        // 进度更新
        audioController.onProgressUpdate = ((progress) => {
            this.recordListeningProgress(progress);
            this.setProgress(progress);
            this.syncCurrentLyric(progress.currentTime);
        });

        audioController.onVolumeChange = (rawVolume) => {
            const volume = this.normalizeVolume(rawVolume);
            currentVolumeStore.setValue(volume);
            setUserPreference("volume", volume);
            // 防漂移：非 TrackPlayer 入口的音量变化也同步 mute/lastVolume
            if (volume > 0) {
                if (this.isMute) {
                    this.setMuteState(false);
                }
                this.setLastVolume(volume);
            }
        };

        audioController.onSpeedChange = (speed) => {
            currentSpeedStore.setValue(speed);
            if (!dlnaDeviceStore.getValue()) {
                setUserPreference("speed", speed);
            }
        };

        audioController.onPitchChange = (semitones) => {
            currentPitchStore.setValue(semitones);
            if (!dlnaDeviceStore.getValue()) {
                setUserPreference("pitch", semitones);
            }
        };

        audioController.onPlayerStateChanged = (state) => {
            this.setPlayerState(state);
        };

        audioController.onError = async (type, reason) => {
            if (type === ErrorReason.AudioDeviceUnavailable) {
                // 输出设备没了，跟当前歌曲无关：走设备策略，不能触发跳过下一首
                await this.handleAudioDeviceLoss("error", reason);
                return;
            }
            this.ee.emit(PlayerEvents.Error, audioController.musicItem, reason);
        };

        audioController.onAudioDevicesChanged = ({ removed, added }) => {
            if (removed) {
                void this.handleAudioDeviceLoss("removed");
            }
            if (added) {
                void this.restorePreferredAudioDevice();
            }
        };


        this.audioController = audioController;
    }

    public async setDlnaDevice(device: DlnaDevice | null) {
        if (this.switchingOutput || dlnaDeviceStore.getValue()?.id === device?.id) {
            return;
        }
        this.switchingOutput = true;
        const currentMusic = this.currentMusic;
        const currentTime = this.progress.currentTime;
        const autoPlay = isPlaybackActive(this.playerState);
        this.cancelMediaLoad();
        try {
            if (this.audioController instanceof DlnaAudioController) {
                await this.audioController.disconnect();
            } else {
                this.localPlaybackRate = { speed: this.speed, pitch: this.pitch };
                await this.audioController.suspendForVideo?.();
            }
            this.audioController.destroy();
            this.createAudioController(device ? new DlnaAudioController(device) : new LibmpvAudioController());
            dlnaDeviceStore.setValue(device);
            this.audioController.setVolume(this.isMute ? 0 : this.volume);
            this.audioController.setSpeed(device ? 1 : this.localPlaybackRate?.speed ?? this.speed);
            this.audioController.setPitch(device ? 0 : this.localPlaybackRate?.pitch ?? this.pitch);
            if (!device) {
                await this.restorePreferredAudioDevice();
                await this.setWasapiExclusive(!!AppConfig.getConfig("playMusic.wasapiExclusive"));
            }
            if (currentMusic && this.isCurrentMusic(currentMusic)) {
                const { generation, signal } = this.beginMediaLoad();
                const { mediaSource } = await this.fetchMediaSource(currentMusic, this.currentQuality, signal);
                if (!this.hasPlayableMediaSource(mediaSource)) {
                    throw new Error("mediaSource.url is empty");
                }
                if (this.isCurrentMediaLoad(generation, signal) && this.isCurrentMusic(currentMusic)) {
                    this.setTrack(mediaSource, currentMusic, { seekTo: currentTime > 0 ? currentTime : undefined, autoPlay });
                    if (!autoPlay) {
                        this.audioController.pause();
                    }
                }
            }
        } finally {
            this.switchingOutput = false;
        }
    }

    public async setup() {
        // 1. Config
        const [repeatMode, currentMusic, currentProgress, volume, speed, pitch, defaultQuality, mute, lastVol] = [
            getUserPreference("repeatMode"),
            getUserPreference("currentMusic"),
            getUserPreference("currentProgress"),
            getUserPreference("volume"),
            getUserPreference("speed"),
            getUserPreference("pitch"),
            getUserPreference("currentQuality") || AppConfig.getConfig("playMusic.defaultQuality"),
            getUserPreference("mute"),
            getUserPreference("lastVolume"),
        ];
        const playList = ((await getUserPreferenceIDB("playList")) ?? []).filter(it => !!it);
        addSortProperty(playList);
        const deviceId = AppConfig.getConfig("playMusic.audioOutputDevice")?.deviceId;

        // 2. init audio controller
        this.createAudioController();
        this.setupEvents();
        window.addEventListener("pagehide", this.flushProgressPreference);

        // 3. resume state
        musicQueueStore.setValue(playList);
        this.indexMap.update(playList);

        if (repeatMode) {
            this.setRepeatMode(repeatMode as RepeatMode);
        }

        // Prefer the playlist item so restored tracks keep full metadata for lyric plugins.
        const playlistIndex = this.findMusicIndex(currentMusic);
        const restoredMusic = playlistIndex >= 0
            ? playList[playlistIndex]
            : currentMusic ?? null;
        const restoredProgress =
            typeof currentProgress === "number"
            && Number.isFinite(currentProgress)
            && currentProgress >= 0
                ? currentProgress
                : null;

        // Restore last progress before lyric fetch so the active line is correct.
        if (restoredMusic && restoredProgress !== null) {
            progressStore.setValue({
                currentTime: restoredProgress,
                duration: Infinity,
            });
        }

        // setCurrentMusic triggers lyric loading for the restored track.
        this.setCurrentMusic(restoredMusic);
        this.currentIndex = playlistIndex;

        void this.setAudioOutputDevice(deviceId);

        // Windows WASAPI exclusive: apply preference before first play.
        if (AppConfig.getConfig("playMusic.wasapiExclusive")) {
            void this.setWasapiExclusive(true);
        }
        AppConfig.onConfigUpdate((patch) => {
            if (Object.prototype.hasOwnProperty.call(patch, "playMusic.wasapiExclusive")) {
                void this.setWasapiExclusive(!!patch["playMusic.wasapiExclusive"]);
            }
        });

        if (volume !== null && volume !== undefined) {
            this.audioController.setVolume(this.normalizeVolume(volume));
        }

        // restore mute/lastVolume state
        const restoredLastVolume = (lastVol !== null && lastVol !== undefined)
            ? this.normalizeVolume(lastVol)
            : 0.5;
        this.setLastVolume(restoredLastVolume);

        if (mute) {
            this.setMuteState(true);
            this.audioController.setVolume(0);
            currentVolumeStore.setValue(0);
            setUserPreference("volume", 0);
        }

        if (speed) {
            this.setSpeed(speed);
        }

        if (pitch) {
            this.setPitch(pitch);
        }

        // 4. fetch music source (lyrics already requested in setCurrentMusic)
        if (!restoredMusic) {
            return;
        }
        const { generation, signal } = this.beginMediaLoad();
        this.fetchMediaSource(restoredMusic, defaultQuality ?? undefined, signal).then(({ mediaSource, quality }) => {
            if (
                this.isCurrentMediaLoad(generation, signal)
                && this.isCurrentMusic(restoredMusic)
            ) {
                if (!this.hasPlayableMediaSource(mediaSource)) {
                    logger.logError(
                        "restore media source is empty",
                        new Error("restore media source is empty"),
                        restoredMusic,
                    );
                    return;
                }

                this.setTrack(mediaSource, restoredMusic, {
                    seekTo: restoredProgress ?? undefined,
                    autoPlay: false,
                });
                this.setCurrentQuality(quality);

                // If the first lyric request raced or failed during startup, retry once
                // after the media source is ready (plugins/network more likely available).
                if (!this.lyric?.parser) {
                    void this.fetchCurrentLyric(true);
                } else if (restoredProgress !== null) {
                    this.syncCurrentLyric(restoredProgress);
                }
            }
        }).catch(voidCallback);
    }


    // 切换播放模式
    public toggleRepeatMode() {
        let nextRepeatMode = this.repeatMode;
        switch (nextRepeatMode) {
            case RepeatMode.Shuffle:
                nextRepeatMode = RepeatMode.Loop;
                break;
            case RepeatMode.Loop:
                nextRepeatMode = RepeatMode.Queue;
                break;
            case RepeatMode.Queue:
                nextRepeatMode = RepeatMode.Shuffle;
                break;
        }

        this.setRepeatMode(nextRepeatMode);
    }

    public async playIndex(index: number, options: IPlayOptions = {}) {
        if (this.pluginMigrationActive) {
            return;
        }
        if (!this.autoSkippingOnError) {
            this.consecutiveErrorSkips = 0;
        }
        const { refreshSource, restartOnSameMedia = true, seekTo, quality: intendedQuality } = options;
        if (index === -1 && this.musicQueue.length === 0) {
            // 播放列表为空
            return;
        }
        // 1. normalize index
        index = (index + this.musicQueue.length) % this.musicQueue.length;

        // 2. same media
        // 上一次载入失败（取源报错、离线、启动恢复失败）后控制器没有 source，
        // seekTo/play 都是空操作。此时必须走完整载入流程，否则再次点同一首歌
        // 会毫无反应——没有缓冲态、没有报错、也不会重试。
        if (
            this.currentIndex === index
            && this.isCurrentMusic(this.musicQueue[index])
            && !refreshSource
            && this.audioController.hasSource
        ) {
            if (restartOnSameMedia) {
                this.seekTo(0);
            }
            this.audioController.play();
            if (restartOnSameMedia && this.audioController.hasSource) {
                recordPlayback(this.musicQueue[index]);
            }

            return;
        }

        const { generation, signal } = this.beginMediaLoad();

        // update music
        const nextMusicItem = this.musicQueue[index];
        this.setCurrentMusic(nextMusicItem);
        this.currentIndex = index;

        this.setPlayerState(PlayerState.Buffering);
        this.audioController.prepareTrack?.(nextMusicItem);

        try {
            const { mediaSource, quality } = await this.fetchMediaSource(
                nextMusicItem,
                intendedQuality,
                signal,
            );

            if (!this.hasPlayableMediaSource(mediaSource)) {
                throw new Error("mediaSource.url is empty");
            }

            if (
                !this.isCurrentMediaLoad(generation, signal)
                || !this.isCurrentMusic(nextMusicItem)
            ) {
                return;
            }

            this.setCurrentQuality(quality);
            this.setTrack(mediaSource, nextMusicItem, {
                seekTo,
                autoPlay: true,
            });
            recordPlayback(nextMusicItem);

            // extra information
            const musicInfo = await this.withAbort(
                PluginManager.invoke(getMediaPluginDelegate(nextMusicItem), "entities.get", { entity: nextMusicItem }).catch(voidCallback),
                signal,
            );

            if (!(
                musicInfo
                && this.isCurrentMediaLoad(generation, signal)
                && this.isCurrentMusic(nextMusicItem)
                && typeof musicInfo === "object"
            )) {
                return;
            }

            this.setCurrentMusic({
                ...nextMusicItem,
                ...musicInfo,
                platform: nextMusicItem.platform,
                id: nextMusicItem.id,
            });

        } catch (e) {
            if (!this.isCurrentMediaLoad(generation, signal)) {
                return;
            }
            // 播放失败
            this.setCurrentQuality(AppConfig.getConfig("playMusic.defaultQuality") ?? "128k");
            this.audioController.reset();
            this.ee.emit(PlayerEvents.Error, nextMusicItem, e);
        }


    }

    public async playMusic(musicItem: IMusic.IMusicItem, options: IPlayOptions = {}) {
        if (this.pluginMigrationActive) {
            return;
        }
        if (!musicItem) {
            return;
        }
        const queueIndex = this.findMusicIndex(musicItem);
        if (queueIndex === -1) {
            // TODO: 用add代替
            const newQueue = [
                ...this.musicQueue,
                {
                    ...musicItem,
                    [timeStampSymbol]: Date.now(),
                    [sortIndexSymbol]: 0,
                },
            ];
            this.setMusicQueue(newQueue);
            await this.playIndex(newQueue.length - 1, options);
        } else {
            await this.playIndex(queueIndex, options);
        }
    }

    public async playMusicById(platform: string, id: string, quality?: IMusic.IQualityKey) {
        return this.playMusicByPluginId({ platform }, id, quality);
    }

    public async playMusicByPluginId(
        pluginDelegate: IPluginDelegateReference,
        id: string,
        quality?: IMusic.IQualityKey,
    ) {
        if (this.pluginMigrationActive) {
            return;
        }
        const migrationRevision = this.pluginMigrationRevision;
        const { platform } = pluginDelegate;
        const identifierBase = createMusicIdentifierBase(platform, id);
        const normalizedId = String(identifierBase.id);

        // 1. Try to find in current queue first (canonical id or aliases)
        const queueIndex = this.musicQueue.findIndex((item) =>
            matchesMusicIdentifier(item, platform, normalizedId),
        );
        if (queueIndex !== -1) {
            return this.playIndex(queueIndex, { quality });
        }

        // 2. Prefer getMusicInfo for full metadata; fall back to bare id aliases.
        let musicInfo: Record<string, unknown> | null = null;
        try {
            const result = await PluginManager.invoke(pluginDelegate, "entities.get", { entity: identifierBase });
            if (result && typeof result === "object") {
                musicInfo = result as Record<string, unknown>;
            }
        } catch (e) {
            logger.logError(
                "playMusicById getMusicInfo failed, falling back to bare id",
                toError(e),
            );
        }

        if (migrationRevision !== this.pluginMigrationRevision || this.pluginMigrationActive) {
            return;
        }
        try {
            const musicItem = bindMediaToPlugin(
                buildPlayByIdMusicItem(platform, normalizedId, musicInfo),
                pluginDelegate,
            ) as IMusic.IMusicItem;
            return await this.playMusic(musicItem, { quality });
        } catch (e) {
            logger.logError("playMusicById failed", toError(e));
            throw e instanceof Error ? e : new Error(String(e));
        }
    }

    public async playMusicWithReplaceQueue(musicList: IMusic.IMusicItem[], musicItem?: IMusic.IMusicItem) {
        if (this.pluginMigrationActive) {
            return;
        }
        if (!musicList.length && !musicItem) {
            return;
        }
        addSortProperty(musicList);
        if (this.repeatMode === RepeatMode.Shuffle) {
            musicList = shuffle(musicList);
        }
        musicItem = musicItem ?? musicList[0];
        this.setMusicQueue(musicList);
        await this.playMusic(musicItem);
    }

    public skipToPrev() {
        if (this.pluginMigrationActive) {
            return;
        }
        if (this.isEmpty) {
            this.setCurrentMusic(null);
            this.currentIndex = -1;
            return;
        }
        this.playIndex(this.currentIndex - 1);
    }

    public skipToNext() {
        if (this.pluginMigrationActive) {
            return;
        }
        if (this.isEmpty) {
            this.setCurrentMusic(null);
            this.currentIndex = -1;
            return;
        }
        this.playIndex(this.currentIndex + 1);
    }


    // 重置播放状态
    public reset() {
        if (this.pluginMigrationActive) {
            return;
        }
        this.consecutiveErrorSkips = 0;
        this.cancelMediaLoad();
        this.cancelLyricLoad();
        this.audioController.reset();
        this.setMusicQueue([]);
        this.setCurrentMusic(null);
        this.resetProgress();
        this.currentIndex = -1;

    }

    public seekTo(seconds: number) {
        const nextCurrentTime = this.normalizeSeekTime(seconds);

        this.audioController.seekTo(nextCurrentTime);

        const duration = this.progress.duration;
        if (isFinite(duration) && duration > 0) {
            this.setProgress({
                currentTime: nextCurrentTime,
                duration,
            }, true);
            this.syncCurrentLyric(nextCurrentTime);
        }
    }

    /** 设置当前歌曲的歌词偏移，并保存到该媒体的偏好中。正数表示歌词提前。 */
    public setLyricOffset(offsetSeconds: number) {
        if (this.pluginMigrationActive) {
            return false;
        }
        const musicItem = this.currentMusic;
        const parser = this.lyric?.parser;
        if (!musicItem || !parser) {
            return false;
        }

        const offset = normalizeLyricOffset(offsetSeconds);
        // The user-facing offset follows MusicFree's convention: negative delays
        // lyrics and positive values advance them. The parser stores the actual
        // timeline shift, so its sign is inverted here.
        const parserOffset = -offset;
        if (Math.abs(parser.getTimeOffset() - parserOffset) < 0.0001) {
            return true;
        }

        parser.setTimeOffset(parserOffset);
        const offsetMap = getUserPreference("lyricOffset") ?? {};
        const mediaKey = getMediaPrimaryKey(musicItem);
        const nextOffsetMap = {
            ...offsetMap,
            [mediaKey]: offset,
        };
        setUserPreference("lyricOffset", nextOffsetMap);

        // Recalculate the active line immediately so all lyric views update before
        // the next audio progress tick arrives.
        this.syncCurrentLyric(this.progress.currentTime);
        this.ee.emit(PlayerEvents.LyricChanged, parser);
        return true;
    }

    public pause() {
        this.audioController.pause();
        if (this.playerState !== this.audioController.playerState) {
            this.setPlayerState(this.audioController.playerState);
        }
    }

    public async suspendForVideo() {
        if (!this.videoSuspension) {
            this.videoSuspension = {
                musicItem: this.currentMusic,
                currentTime: this.progress.currentTime,
            };
        }
        this.pause();
        await this.audioController.suspendForVideo?.();
    }

    public restoreAfterVideo() {
        const suspension = this.videoSuspension;
        this.videoSuspension = null;
        if (
            !suspension
            || this.audioController.hasSource
            || !suspension.musicItem
            || !this.currentMusic
            || !isSameMedia(suspension.musicItem, this.currentMusic)
        ) {
            return;
        }
        this.audioController.reloadTrack?.({
            seekTo: suspension.currentTime,
            autoPlay: false,
        });
    }

    public resume() {
        if (this.pluginMigrationActive) {
            return;
        }
        this.audioController.play();

        if (this.playerState !== this.audioController.playerState) {
            this.setPlayerState(this.audioController.playerState);
        }
    }

    public setVolume(volume: number) {
        const normalized = this.normalizeVolume(volume);
        this.audioController.setVolume(normalized);
        if (normalized > 0) {
            this.setLastVolume(normalized);
            this.setMuteState(false);
        }
    }

    public adjustVolume(delta: number) {
        if (this.isMute && delta > 0) {
            // 静音状态下增加音量：先恢复再调整
            const base = this.lastVolume > 0 ? this.lastVolume : 0;
            this.setMuteState(false);
            this.setVolume(base + delta);
        } else {
            this.setVolume(this.volume + delta);
        }
    }

    public setMute(isMute: boolean) {
        if (isMute) {
            if (this.volume > 0) {
                this.setLastVolume(this.volume);
            }
            this.setMuteState(true);
            this.audioController.setVolume(0);
        } else {
            this.setMuteState(false);
            const restoreVolume = this.lastVolume > 0 ? this.lastVolume : 0.5;
            this.setVolume(restoreVolume);
        }
    }

    public toggleMute() {
        this.setMute(!this.isMute);
    }

    public setSpeed(speed: number) {
        this.audioController.setSpeed(speed);
    }

    public setPitch(semitones: number) {
        this.audioController.setPitch(semitones);
    }

    public addNext(musicItems: IMusic.IMusicItem | IMusic.IMusicItem[]) {
        if (this.pluginMigrationActive) {
            return;
        }
        let _musicItems: IMusic.IMusicItem[];
        if (Array.isArray(musicItems)) {
            _musicItems = musicItems;
        } else {
            _musicItems = [musicItems];
        }

        const now = Date.now();

        let duplicateIndex = -1;
        _musicItems.forEach((item, index) => {
            _musicItems[index] = {
                ...item,
                [timeStampSymbol]: now,
                [sortIndexSymbol]: index,
            };
            if (duplicateIndex === -1 && this.isCurrentMusic(item)) {
                duplicateIndex = index;
            }
        });

        if (duplicateIndex !== -1) {
            _musicItems = [
                _musicItems[duplicateIndex],
                ..._musicItems.slice(0, duplicateIndex),
                ..._musicItems.slice(duplicateIndex + 1),
            ];
        }


        const startPart = [];
        const tailPart = [];

        const oldQueue = this.musicQueue;
        const uniqueMap = createUniqueMap(_musicItems);

        for (let i = 0; i < oldQueue.length; ++i) {
            if (i <= this.currentIndex) {
                if (!uniqueMap.has(oldQueue[i])) {
                    startPart.push(oldQueue[i]);
                }
            } else {
                if (!uniqueMap.has(oldQueue[i])) {
                    tailPart.push(oldQueue[i]);
                }
            }
        }


        const newQueue = [
            ...startPart,
            ..._musicItems,
            ...tailPart,
        ];

        this.setMusicQueue(newQueue);
    }


    public removeMusic(musicItems: IMusic.IMusicItem | IMusic.IMusicItem[] | number) {
        if (this.pluginMigrationActive) {
            return;
        }
        if (Array.isArray(musicItems)) {
            const uniqueMap = createUniqueMap(musicItems);

            const newQueue = [];
            const oldQueue = this.musicQueue;

            for (let i = 0; i < oldQueue.length; i++) {
                const musicItem = oldQueue[i];
                if (uniqueMap.has(musicItem)) {
                    if (this.currentIndex === i) {
                        this.audioController.reset();
                        this.currentIndex = -1;
                        resetProgress();
                        this.setCurrentMusic(null);
                    }
                } else {
                    newQueue.push(musicItem);
                    if (this.currentIndex === i) {
                        this.currentIndex = newQueue.length - 1;
                    }
                }
            }
            this.setMusicQueue(newQueue);
        } else {

            const musicIndex = typeof musicItems === "number" ? musicItems : this.findMusicIndex(musicItems);
            if (musicIndex === -1) {
                return;
            }
            if (musicIndex === this.currentIndex) {
                this.cancelMediaLoad();
                this.audioController.reset();
                this.currentIndex = -1;
                resetProgress();
                this.setCurrentMusic(null);
            }

            const newQueue = [...this.musicQueue];
            newQueue.splice(musicIndex, 1);
            this.setMusicQueue(newQueue);
        }
    }


    public async setQuality(quality: IMusic.IQualityKey) {
        const currentMusic = this.currentMusic;
        if (!currentMusic) {
            return false;
        }

        if (quality === this.currentQuality) {
            return true;
        }

        const declaredQualityKeys = PluginManager.getMediaQualityKeys(currentMusic);
        if (declaredQualityKeys.length && !declaredQualityKeys.includes(quality)) {
            return false;
        }

        const { generation, signal } = this.beginMediaLoad();

        try {
            let mediaSource: IPlugin.IMediaSourceResult | null = null;
            let realQuality = quality;

            const directResolved = await this.resolveDirectMediaSource(
                currentMusic,
                quality,
                signal,
            );
            if (directResolved) {
                realQuality = directResolved.quality;
                mediaSource = directResolved.mediaSource;
            } else {
                const resolved = await resolveMediaSourceWithFallback({
                    musicItem: currentMusic,
                    qualityOrder: [quality],
                    mode: "playback",
                    signal,
                });
                mediaSource = resolved?.mediaSource ?? null;
                realQuality = resolved?.quality ?? quality;
            }

            if (
                !this.isCurrentMediaLoad(generation, signal)
                || !this.isCurrentMusic(currentMusic)
            ) {
                return false;
            }

            if (!this.hasPlayableMediaSource(mediaSource)) {
                logger.logError(
                    "quality media source is empty",
                    new Error("quality media source is empty"),
                    {
                        musicItem: currentMusic,
                        quality,
                    },
                );
                return false;
            }

            if (typeof mediaSource.quality === "string" && mediaSource.quality.trim()) {
                realQuality = mediaSource.quality as IMusic.IQualityKey;
            }

            // 切歌期间 progressStore 仍是上一首的进度（resetProgress 只在 setTrack
            // 里发生）。此时若在新歌缓冲中切音质，会把新歌 seek 到上一首的位置，
            // 所以只有当前 source 真的已载入时才沿用进度。
            this.setTrack(mediaSource, currentMusic, {
                seekTo: this.audioController.hasSource
                    ? this.progress.currentTime ?? 0
                    : 0,
                autoPlay: isPlaybackActive(this.playerState),
            });
            this.setCurrentQuality(realQuality);
            return true;
        } catch (e) {
            if (!this.isCurrentMediaLoad(generation, signal)) {
                return false;
            }
            logger.logError("set quality failed", toError(e));
            return false;
        }
    }

    public setRepeatMode(repeatMode: RepeatMode) {
        if (repeatMode === RepeatMode.Shuffle) {
            this.setMusicQueue(shuffle(this.musicQueue));
        } else if (this.repeatMode === RepeatMode.Shuffle) {
            this.setMusicQueue(sortByTimestampAndIndex(this.musicQueue, true));
        }
        repeatModeStore.setValue(repeatMode);
        setUserPreference("repeatMode", repeatMode);
        this.ee.emit(PlayerEvents.RepeatModeChanged, repeatMode);
    }

    public async setAudioOutputDevice(deviceId?: string) {
        // "" / "auto" / "default" 都表示跟随系统默认输出
        this.preferredSinkId = !deviceId || deviceId === "auto" || deviceId === "default"
            ? ""
            : deviceId;
        this.sinkFallbackActive = false;
        await this.applyAudioOutputDevice(this.preferredSinkId);
    }

    private async applyAudioOutputDevice(deviceId: string) {
        try {
            await this.audioController.setSinkId(deviceId);
        } catch (e) {
            logger.logError("设置音频输出设备失败", toError(e));
            toast.error(toError(e).message);
        }
    }

    /**
     * 输出设备不可用时的统一入口。
     *
     * - `removed`：设备列表少了一项，但播放可能仍在继续（`auto` 会跟随新的默认
     *   设备），只需要按偏好决定停不停。
     * - `error`：libmpv 因为打不开设备结束了当前文件，音源必须重新载入，否则连
     *   播放按钮都点不动。
     *
     * 同一次拔出往往两种信号都会来，且先后顺序不固定：策略部分用时间窗去重，恢复
     * 部分只受重载节流限制，不会被去重吞掉。
     */
    private async handleAudioDeviceLoss(
        cause: "error" | "removed",
        reason?: unknown,
    ) {
        const now = Date.now();
        const duplicated = now - this.audioDeviceLossAt < AUDIO_DEVICE_LOSS_GUARD_MS;
        this.audioDeviceLossAt = now;
        const keepPlaying = AppConfig.getConfig("playMusic.whenDeviceRemoved") !== "pause";
        const reasonMessage = reason instanceof Error ? reason.message : String(reason ?? "");
        const shouldDisableExclusive = cause === "error"
            && AppConfig.getConfig("playMusic.wasapiExclusive")
            && WASAPI_EXCLUSIVE_INIT_ERROR.test(reasonMessage);

        if (cause === "removed") {
            if (duplicated) {
                return;
            }
            if (!keepPlaying && isPlaybackActive(this.playerState)) {
                this.pause();
            }
            await this.fallbackToDefaultOutputDevice();
            return;
        }

        logger.logInfo("audio output device is unavailable", {
            reason: reasonMessage,
            deviceId: this.preferredSinkId || "auto",
        });

        if (shouldDisableExclusive) {
            logger.logInfo("WASAPI exclusive mode disabled after audio initialization failure");
            await this.setWasapiExclusive(false);
            await AppConfig.setConfig({ "playMusic.wasapiExclusive": false });
        }

        // 回落之后如果还是打不开设备，就不再重试，避免重载风暴。
        // 但独占刚被关闭时输出模式已变更，必须允许这一次共享模式重载。
        if (
            !shouldDisableExclusive
            && now - this.audioDeviceReloadAt < AUDIO_DEVICE_LOSS_GUARD_MS
        ) {
            this.setPlayerState(PlayerState.Paused);
            return;
        }
        this.audioDeviceReloadAt = now;

        const resumeAt = this.progress.currentTime ?? 0;
        await this.fallbackToDefaultOutputDevice();

        // autoPlay 省略时沿用重载前的播放意图：错误已经把 playerState 改成
        // Paused，这里读不出用户到底是不是在播。
        const reloaded = this.audioController.reloadTrack?.({
            seekTo: resumeAt,
            autoPlay: keepPlaying || shouldDisableExclusive ? undefined : false,
        });
        if (!reloaded) {
            this.setPlayerState(PlayerState.Paused);
        }
    }

    /** 首选设备已经消失时临时改用系统默认输出，否则后面每一首都会打不开设备。 */
    private async fallbackToDefaultOutputDevice() {
        if (!this.preferredSinkId || this.sinkFallbackActive) {
            return;
        }
        const devices = await this.listNativeAudioDeviceIds();
        if (devices?.has(this.preferredSinkId)) {
            return;
        }
        this.sinkFallbackActive = true;
        await this.applyAudioOutputDevice("");
    }

    /** 首选设备重新出现时切回去，避免回落状态一直生效。 */
    private async restorePreferredAudioDevice() {
        if (!this.sinkFallbackActive || !this.preferredSinkId) {
            return;
        }
        const devices = await this.listNativeAudioDeviceIds();
        if (!devices?.has(this.preferredSinkId)) {
            return;
        }
        this.sinkFallbackActive = false;
        await this.applyAudioOutputDevice(this.preferredSinkId);
    }

    private async listNativeAudioDeviceIds() {
        try {
            const devices = await nativePlayback.listAudioDevices();
            return new Set(devices.map((device) => device.id));
        } catch (e) {
            logger.logInfo("list audio devices failed", toError(e));
            return null;
        }
    }

    /**
     * Enable or disable Windows WASAPI exclusive mode on the libmpv audio path.
     * No-op on non-Windows builds where the host ignores the exclusive flag.
     */
    public async setWasapiExclusive(enabled: boolean) {
        try {
            await this.audioController.setAudioExclusive?.(enabled);
        } catch (e) {
            logger.logError("设置 WASAPI 独占模式失败", toError(e));
            toast.error(toError(e).message);
        }
    }

    public setMusicQueue(musicQueue: IMusic.IMusicItem[]) {
        if (this.pluginMigrationActive) {
            return;
        }
        musicQueueStore.setValue(musicQueue);
        setUserPreferenceIDB("playList", musicQueue);
        this.indexMap.update(musicQueue);
        this.currentIndex = this.findMusicIndex(this.currentMusic);
    }

    /** Pause playback and invalidate all requests holding pre-migration identities. */
    public beginPluginIdentityMigration() {
        if (this.pluginMigrationActive) {
            throw new Error("plugin_migration_busy");
        }
        this.pluginMigrationActive = true;
        this.pluginMigrationRevision++;
        this.pause();
        this.cancelMediaLoad();
        this.cancelLyricLoad();
        invalidatePrefetchedMediaSources();
        return () => {
            this.pluginMigrationActive = false;
            void this.fetchCurrentLyric(true);
        };
    }

    public async applyPluginIdentityMigration(
        transform: (item: IMusic.IMusicItem) => IMusic.IMusicItem,
        transformQueue: (items: IMusic.IMusicItem[]) => IMusic.IMusicItem[],
    ) {
        const current = this.currentMusic ? transform(this.currentMusic) : null;
        const queue = transformQueue(this.musicQueue);
        if (!await setUserPreferenceIDB("playList", queue)) {
            throw new Error("plugin_migration_persistence_failed");
        }
        if (current) {
            setUserPreferenceChecked("currentMusic", current);
        }
        currentMusicStore.setValue(current);
        this.audioController.musicItem = current;
        musicQueueStore.setValue(queue);
        this.indexMap.update(queue);
        this.currentIndex = this.findMusicIndex(current);
        if (this.videoSuspension?.musicItem) {
            this.videoSuspension.musicItem = transform(this.videoSuspension.musicItem);
        }
        this.setCurrentLyric(null);
        this.ee.emit(PlayerEvents.MusicChanged, current);
    }


    public async fetchCurrentLyric(forceLoad = false) {
        if (this.pluginMigrationActive) {
            return;
        }
        const currentMusic = this.currentMusic;

        if (!currentMusic) {
            this.cancelLyricLoad();
            this.setCurrentLyric(null);
            return;
        }

        const currentLyric = this.lyric;
        if (
            !forceLoad &&
            currentLyric &&
            currentLyric.parser?.musicItem &&
            this.isCurrentMusic(currentLyric.parser.musicItem)
        ) {
            return;
        }
        const { generation, signal } = this.beginLyricLoad();
        try {
            // 获取被关联的歌词
            const linkedLyricItem = await this.withAbort(
                getLinkedLyric(currentMusic),
                signal,
            );
            let lyricSource: ILyric.ILyricSource | null = null;

            if (linkedLyricItem) {
                lyricSource = await this.withAbort(
                    PluginManager.invoke(getMediaPluginDelegate(linkedLyricItem), "lyrics.get", { entity: linkedLyricItem }),
                    signal,
                );
            }
            if (
                !lyricSource
                && this.isCurrentLyricLoad(generation, signal)
                && this.isCurrentMusic(currentMusic)
            ) {
                lyricSource = await this.withAbort(
                    PluginManager.invoke(getMediaPluginDelegate(currentMusic), "lyrics.get", { entity: currentMusic }),
                    signal,
                );
            }

            if (
                !this.isCurrentLyricLoad(generation, signal)
                || !this.isCurrentMusic(currentMusic)
            ) {
                return;
            }

            if (!lyricSource?.rawLrc && !lyricSource?.translation && !lyricSource?.romanization) {
                this.setCurrentLyric({});
                return;
            }
            const parser = new LyricParser(lyricSource.rawLrc ?? "", {
                musicItem: currentMusic,
                format: lyricSource.format,
                translation: lyricSource.translation,
                romanization: lyricSource.romanization,
                timeOffset: -normalizeLyricOffset(
                    getUserPreference("lyricOffset")?.[getMediaPrimaryKey(currentMusic)],
                ),
            });

            this.setCurrentLyric({
                parser,
                currentLrc: parser.getPosition(this.progress.currentTime || 0),
            });
        } catch (e) {
            if (!this.isCurrentLyricLoad(generation, signal)) {
                return;
            }
            logger.logError("歌词解析失败", toError(e));
            // Do not clear lyrics of a newer track if this request is stale
            if (this.isCurrentMusic(currentMusic)) {
                this.setCurrentLyric({});
            }
        }


    }


    private async resolveDirectMediaSource(
        musicItem: IMusic.IMusicItem,
        quality: IMusic.IQualityKey,
        signal: AbortSignal,
    ): Promise<{
        quality: IMusic.IQualityKey;
        mediaSource: IPlugin.IMediaSourceResult | null;
    } | null> {
        // 1. 判断是否已下载（原生音频引擎直接读取真实本地路径，不能转为 WebView 的 asset URL）。
        const downloadedData = getInternalData<IMusic.IMusicItemInternalData>(
            musicItem,
            "downloadData",
        );
        if (downloadedData) {
            const { quality: downloadedQuality, path: _path } = downloadedData;
            if (await this.withAbort(fsUtil.isFile(_path), signal)) {
                return {
                    quality: downloadedQuality,
                    mediaSource: {
                        url: normalizeNativeSourceUrl(_path),
                    },
                };
            }
        }

        // 2. 本地音乐不走在线插件换源链路，直接解析本地文件。
        if (isLocalMusic(musicItem)) {
            const resolved = await this.withAbort(
                PluginManager.invoke(
                    getMediaPluginDelegate(musicItem),
                    "media.resolve",
                    { entity: musicItem, quality },
                ).catch(() => null),
                signal,
            );
            const fallbackPath = extractLocalTrackPath(musicItem);
            const url = resolved?.url ? normalizeNativeSourceUrl(resolved.url) : fallbackPath;
            return {
                quality,
                mediaSource: url
                    ? {
                        ...(resolved ?? {}),
                        url,
                    }
                    : null,
            };
        }

        return null;
    }

    private async fetchMediaSource(
        musicItem: IMusic.IMusicItem,
        quality: IMusic.IQualityKey | undefined,
        signal: AbortSignal,
    ) {
        const defaultQuality = AppConfig.getConfig("playMusic.defaultQuality") ?? "128k";
        const whenQualityMissing = AppConfig.getConfig("playMusic.whenQualityMissing") ?? "lower";

        const qualityOrder = PluginManager.filterMediaQualityOrder(
            musicItem,
            getQualityOrder(quality ?? defaultQuality, whenQualityMissing),
        );

        let mediaSource: IPlugin.IMediaSourceResult | null = null;
        let realQuality: IMusic.IQualityKey = qualityOrder[0] ?? quality ?? defaultQuality;

        const directResolved = await this.resolveDirectMediaSource(
            musicItem,
            realQuality,
            signal,
        );
        if (directResolved) {
            return directResolved;
        }

        // Listening recognition and other quick-play entry points may have
        // already resolved a short-lived plugin URL. Reuse it before asking
        // the plugin for another (often expiring) URL.
        const prefetched = getPrefetchedMediaSource(musicItem, qualityOrder);
        if (prefetched) {
            return {
                mediaSource: prefetched.mediaSource as IPlugin.IMediaSourceResult,
                quality: prefetched.quality as IMusic.IQualityKey,
            };
        }

        // 2. 如果没有下载：当前插件失败后按播放优先级换源。
        const resolved = await resolveMediaSourceWithFallback({
            musicItem,
            qualityOrder,
            mode: "playback",
            signal,
        });
        if (resolved) {
            mediaSource = resolved.mediaSource;
            realQuality = resolved.quality;
        }
        if (signal.aborted) {
            throw signal.reason;
        }
        return {
            quality: realQuality,
            mediaSource: mediaSource,
        };
    }


    // 只读数据的设置
    private setCurrentMusic(musicItem: IMusic.IMusicItem | null) {
        if (!musicItem || !this.isCurrentMusic(musicItem)) {
            this.flushProgressPreference();
            currentMusicStore.setValue(musicItem);
            this.ee.emit(PlayerEvents.MusicChanged, musicItem);
            // Clear first so the UI shows loading, then start the async lyric fetch.
            this.setCurrentLyric(null);
            void this.fetchCurrentLyric();

            if (musicItem) {
                setUserPreference("currentMusic", musicItem);
            } else {
                removeUserPreference("currentMusic");
            }
        } else {
            // 相同的歌曲，不需要额外触发事件
            currentMusicStore.setValue(musicItem);
        }
    }

    private persistProgressPreference(currentTime: number, force = false): void {
        this.pendingProgressTime = currentTime;
        const now = performance.now();
        if (!shouldPersistPlaybackProgress(
            this.lastProgressPersistedAt,
            now,
            force,
            PROGRESS_PERSIST_INTERVAL_MS,
        )) {
            return;
        }

        setUserPreference("currentProgress", currentTime);
        this.pendingProgressTime = null;
        this.lastProgressPersistedAt = now;
    }

    private flushProgressPreference = (): void => {
        if (this.pendingProgressTime === null) {
            return;
        }
        this.persistProgressPreference(this.pendingProgressTime, true);
    };

    private setProgress(progress: CurrentTime, persistImmediately = false) {
        progressStore.setValue(progress);
        this.persistProgressPreference(progress.currentTime, persistImmediately);
        this.ee.emit(PlayerEvents.ProgressChanged, progress);
    }

    private recordListeningProgress(progress: CurrentTime) {
        const musicItem = this.currentMusic;
        const musicKey = musicItem
            ? getListeningStatisticsKey(musicItem)
            : null;
        const observedAt = performance.now();
        const previousAnchor = this.listeningProgressAnchor;

        if (
            this.playerState === PlayerState.Playing
            && musicKey
            && previousAnchor?.musicKey === musicKey
        ) {
            recordListeningDuration(getActualListeningSeconds(
                previousAnchor.currentTime,
                progress.currentTime,
                (observedAt - previousAnchor.observedAt) / 1000,
                this.speed,
            ));
        }

        this.listeningProgressAnchor = this.playerState === PlayerState.Playing && musicKey
            ? {
                musicKey,
                currentTime: progress.currentTime,
                observedAt,
            }
            : null;
    }

    private normalizeSeekTime(seconds: number) {
        const safeSeconds = Math.max(0, Number.isFinite(seconds) ? seconds : 0);
        const duration = this.progress.duration;

        if (!isFinite(duration) || duration <= 0) {
            return safeSeconds;
        }

        return Math.min(safeSeconds, duration);
    }

    private syncCurrentLyric(currentTime: number) {
        if (!this.lyric?.parser) {
            return;
        }

        const active = this.lyric.parser.getActiveState(currentTime);
        const prevLrc = this.lyric.currentLrc;
        const prevWord = this.lyric.currentWord;

        if (
            prevLrc?.index !== active.lineIndex ||
            prevWord?.index !== active.wordIndex ||
            Math.abs((this.lyric.lineProgress ?? 0) - active.lineProgress) > 0.02 ||
            Math.abs((this.lyric.wordProgress ?? 0) - active.wordProgress) > 0.02
        ) {
            this.setCurrentLyric({
                parser: this.lyric.parser,
                currentLrc: active.line ?? undefined,
                currentWord: active.word ?? undefined,
                lineProgress: active.lineProgress,
                wordProgress: active.wordProgress,
            });
        }
    }

    private setCurrentQuality(quality: IMusic.IQualityKey) {
        setUserPreference("currentQuality", quality);
        currentQualityStore.setValue(quality);
    }

    private setCurrentLyric(lyric?: ICurrentLyric | null) {
        const prev = this.lyric;
        currentLyricStore.setValue(lyric ?? null);

        if (lyric?.parser !== prev?.parser) {
            // Full lyric payload changed — notify both full list and active line.
            // Previously only LyricChanged fired, so desktop/mini mode kept a null
            // parsedLrc until the user pressed play and progress updates arrived.
            this.ee.emit(PlayerEvents.LyricChanged, lyric?.parser ?? null);
            this.ee.emit(PlayerEvents.CurrentLyricChanged, lyric?.currentLrc ?? null);
        } else if (lyric?.currentLrc !== prev?.currentLrc) {
            this.ee.emit(PlayerEvents.CurrentLyricChanged, lyric?.currentLrc ?? null);
        }
    }

    private setPlayerState(playerState: PlayerState) {
        if (playerState === PlayerState.Playing) {
            this.consecutiveErrorSkips = 0;
        }
        if (
            this.playerState === PlayerState.Playing &&
            playerState !== PlayerState.Playing
        ) {
            this.flushProgressPreference();
        }
        if (playerState === PlayerState.Playing && this.playerState !== PlayerState.Playing) {
            const musicItem = this.currentMusic;
            this.listeningProgressAnchor = musicItem
                ? {
                    musicKey: getListeningStatisticsKey(musicItem),
                    currentTime: this.progress.currentTime,
                    observedAt: performance.now(),
                }
                : null;
        } else if (playerState !== PlayerState.Playing) {
            this.listeningProgressAnchor = null;
        }

        playerStateStore.setValue(playerState);
        this.ee.emit(PlayerEvents.StateChanged, playerState);
    }

    // 获取音乐在播放列表中的下标
    private findMusicIndex(musicItem?: IMusic.IMusicItem | null) {
        if (!musicItem) {
            return -1;
        }
        return this.indexMap.indexOf(musicItem);
    }


    private resetProgress() {
        this.pendingProgressTime = null;
        this.lastProgressPersistedAt = Number.NEGATIVE_INFINITY;
        resetProgress();
        removeUserPreference("currentProgress");
    }

    private hasPlayableMediaSource(
        mediaSource?: IPlugin.IMediaSourceResult | null,
    ): mediaSource is IPlugin.IMediaSourceResult & { url: string } {
        return !!mediaSource?.url;
    }

    private setTrack(mediaSource: IPlugin.IMediaSourceResult, musicItem: IMusic.IMusicItem, options: ITrackOptions = {
        autoPlay: true,
    }) {
        if (!this.hasPlayableMediaSource(mediaSource)) {
            logger.logError(
                "media source is empty",
                new Error("media source is empty"),
                musicItem,
            );
            throw new Error("mediaSource.url is empty");
        }

        const seekTo = options.seekTo;
        const shouldSeek = seekTo !== undefined && seekTo >= 0;

        // When restoring a seek position, keep the preference and in-memory
        // progress so lyric positioning is not wiped until audio events arrive.
        this.pendingProgressTime = null;
        this.lastProgressPersistedAt = Number.NEGATIVE_INFINITY;
        resetProgress();
        if (!shouldSeek) {
            removeUserPreference("currentProgress");
        }

        this.audioController.setTrackSource(mediaSource, musicItem);

        if (shouldSeek) {
            this.audioController.seekTo(seekTo);
            this.setProgress({
                currentTime: seekTo,
                duration: this.progress.duration,
            }, true);
            this.syncCurrentLyric(seekTo);
        }

        if (options.autoPlay) {
            this.audioController.play();
        }
    }


    // 判断某首歌是否是当前播放的歌曲
    public isCurrentMusic(musicItem: IMusic.IMusicItem) {
        return isSameMedia(musicItem, this.currentMusic);
    }

}


export default new TrackPlayer();
