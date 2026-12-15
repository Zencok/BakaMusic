/**
 * 播放音乐
 */
import nativePlayback from "@shared/native-playback/renderer";
import type { INativePlaybackSnapshot } from "@shared/native-playback/common";
import getUrlExt from "@/renderer/utils/get-url-ext";
import { PlayerState } from "@/common/constant";
import ControllerBase from "@renderer/core/track-player/controller/controller-base";
import { ErrorReason } from "@renderer/core/track-player/enum";
import voidCallback from "@/common/void-callback";
import { requiresRustAudio } from "@/common/rust-audio-policy";
import { IAudioController } from "@/types/audio-controller";
import logger from "@shared/logger/renderer";
import {
    classifyHlsError,
    IHlsRecoveryState,
} from "../hls-error-policy";
import {
    normalizePitchSemitones,
    PITCH_SHIFTER_PARAMETER_NAME,
    PITCH_SHIFTER_PROCESSOR_NAME,
} from "./pitch-shifter";

interface ISinkSelectableAudioContext extends AudioContext {
    setSinkId?: (sinkId: string) => Promise<void>;
}


class AudioController extends ControllerBase implements IAudioController {
    private audio: HTMLAudioElement;
    private sourceId = "";
    private trackSource: IMusic.IMusicSource | null = null;
    private pendingSeek: number | null = null;
    private seekTimer: ReturnType<typeof setTimeout> | null = null;
    private seekStartedAt: number | null = null;
    private seekLanding: { position: number; elapsed: number } | null = null;
    private fallbackAttempted = false;
    private sourceReady = false;
    private destroyed = false;
    private lastSnapshotAt = 0;
    private deviceIds = new Set<string>();
    private readonly onDeviceChange = () => {
        void this.refreshDevices();
        this.refreshPitchOutput();
    };
    private hls: import("hls.js").default | null = null;
    private sourceGeneration = 0;
    private sourceAbortController: AbortController | null = null;
    private playRequested = false;
    private audioContext: ISinkSelectableAudioContext | null = null;
    private mediaElementSource: MediaElementAudioSourceNode | null = null;
    private pitchShifterNode: AudioWorkletNode | null = null;
    private audioGraphSetupPromise: Promise<void> | null = null;
    private outputChannels = 0;
    private pitchSemitones = 0;
    private pitchShifterFailed = false;
    private sinkId = "";
    private _playerState: PlayerState = PlayerState.None;
    get playerState() {
        return this._playerState;
    }
    set playerState(value: PlayerState) {
        const changed = this._playerState !== value;
        this._playerState = value;
        if (changed) this.onPlayerStateChanged?.(value);
        this.publishSnapshot(true);

    }

    public musicItem: IMusic.IMusicItem | null = null;

    get hasSource() {
        return !!this.sourceId;
    }

    constructor() {
        super();
        this.audio = new Audio();
        this.audio.preload = "metadata";
        this.audio.controls = false;
        this.audio.crossOrigin = "anonymous";
        this.audio.preservesPitch = true;

        ////// events
        this.audio.onplaying = () => {
            if (!this.sourceReady || !this.playRequested) return;
            this.playerState = PlayerState.Playing;
        };

        this.audio.onpause = () => {
            if (!this.sourceId) return;
            this.playerState = PlayerState.Paused;
        };

        this.audio.onerror = () => {
            if (this.sourceReady) {
                void this.fallbackToRust(new Error(this.audio.error?.message || "Chromium could not decode this media"));
            }
        };
        this.audio.onloadedmetadata = () => {
            this.applyPendingSeek();
        };

        this.audio.ontimeupdate = () => {
            if (!this.sourceReady || this.pendingSeek !== null) return;
            const landing = this.seekLanding;
            if (landing && this.seekStartedAt !== null && !this.audio.seeking
                && !this.audio.paused && this.audio.currentTime > landing.position) {
                const progress = Math.round(performance.now() - this.seekStartedAt);
                this.seekStartedAt = null;
                this.seekLanding = null;
                logger.logPerf(`Audio seek seeked=${landing.elapsed}ms progress=${progress}ms`);
            }
            this.onProgressUpdate?.({
                currentTime: this.audio.currentTime,
                duration: this.audio.duration,
            });
            this.publishSnapshot();
        };

        const markBuffering = () => {
            if (!this.audio.paused && !this.audio.ended) {
                this.playerState = PlayerState.Buffering;
            }
        };

        const restorePlaybackState = () => {
            if (
                !this.audio.paused
                && !this.audio.ended
                && this.audio.readyState >= HTMLMediaElement.HAVE_FUTURE_DATA
            ) {
                this.playerState = PlayerState.Playing;
            }
        };

        this.audio.onseeking = () => {
            this.resetPitchHistory();
            markBuffering();
        };
        this.audio.onwaiting = markBuffering;
        this.audio.onseeked = () => {
            if (!this.sourceReady || this.audio.seeking) return;
            this.resetPitchHistory();
            if (this.pendingSeek !== null) {
                this.applyPendingSeek();
                return;
            }
            if (this.seekStartedAt !== null && !this.audio.paused && this.playRequested) {
                this.seekLanding = {
                    position: this.audio.currentTime,
                    elapsed: Math.round(performance.now() - this.seekStartedAt),
                };
            }
            this.onProgressUpdate?.({
                currentTime: this.audio.currentTime,
                duration: this.audio.duration,
            });
            restorePlaybackState();
        };
        this.audio.oncanplay = restorePlaybackState;

        this.audio.onended = () => {
            if (!this.sourceReady || !this.audio.ended) return;
            this.playRequested = false;
            this.playerState = PlayerState.Paused;
            this.publishSnapshot(true, { ended: true });
            this.onEnded?.();
        };

        this.audio.onvolumechange = () => {
            this.onVolumeChange?.(this.audio.volume);
            this.publishSnapshot(true);
        };

        this.audio.onratechange = () => {
            this.onSpeedChange?.(this.audio.playbackRate);
            this.publishSnapshot(true);
        };


        navigator.mediaDevices?.addEventListener("devicechange", this.onDeviceChange);
        void this.refreshDevices();
    }

    private publishSnapshot(immediate = false, extra: Partial<INativePlaybackSnapshot> = {}) {
        if (!this.sourceId || (!immediate && Date.now() - this.lastSnapshotAt < 250)) {
            return;
        }
        this.lastSnapshotAt = Date.now();
        const states: Record<PlayerState, INativePlaybackSnapshot["state"]> = {
            [PlayerState.None]: "none",
            [PlayerState.Buffering]: "buffering",
            [PlayerState.Playing]: "playing",
            [PlayerState.Paused]: "paused",
        };
        void nativePlayback.publishSnapshot({
            sourceId: this.sourceId,
            state: states[this.playerState],
            currentTime: Number.isFinite(this.audio.currentTime) ? this.audio.currentTime : 0,
            duration: Number.isFinite(this.audio.duration) ? this.audio.duration : 0,
            volume: this.audio.volume,
            speed: this.audio.playbackRate,
            ...extra,
        }).catch((error) => logger.logInfo("playback snapshot delivery failed", error));
    }

    private async refreshDevices() {
        try {
            const devices = await navigator.mediaDevices?.enumerateDevices();
            if (!devices || this.destroyed) return;
            const ids = new Set(devices.filter((device) => device.kind === "audiooutput").map((device) => device.deviceId));
            const removed = [...this.deviceIds].some((id) => !ids.has(id));
            const added = [...ids].some((id) => !this.deviceIds.has(id));
            this.deviceIds = ids;
            if (removed || added) this.onAudioDevicesChanged?.({ removed, added });
        } catch (error) {
            logger.logInfo("audio device enumeration failed", error);
        }
    }

    private clearSeekTimer() {
        if (this.seekTimer !== null) clearTimeout(this.seekTimer);
        this.seekTimer = null;
    }

    private fail(error: unknown) {
        this.clearSeekTimer();
        this.pendingSeek = null;
        this.audio.pause();
        this.playerState = PlayerState.Paused;
        this.publishSnapshot(true, { state: "error", error: error instanceof Error ? error.message : String(error) });
        this.onError?.(ErrorReason.EmptyResource, error);
    }

    private async fallbackToRust(error: unknown) {
        if (!this.sourceId || !this.sourceReady || this.destroyed) return;
        // The same Chromium failure can fire error and reject the old play() promise.
        // Retire that attempt before resetting the element or starting Rust playback.
        this.sourceGeneration += 1;
        this.resetPitchHistory();
        this.sourceReady = false;
        if (this.fallbackAttempted) {
            this.fail(error);
            return;
        }
        this.fallbackAttempted = true;
        this.clearSeekTimer();
        this.seekLanding = null;
        this.pendingSeek ??= this.audio.currentTime > 0 ? this.audio.currentTime : null;
        this.destroyHls();
        this.audio.pause();
        this.audio.removeAttribute("src");
        this.audio.load();
        this.playerState = PlayerState.Buffering;
        await this.activateSource(true);
    }

    private async activateSource(decode = false) {
        const generation = this.sourceGeneration;
        const sourceId = this.sourceId;
        const trackSource = this.trackSource;
        if (!sourceId || !trackSource?.url) return;
        const headers = { ...(trackSource.headers ?? {}) };
        if (trackSource.userAgent) {
            const name = Object.keys(headers).find((key) => key.toLowerCase() === "user-agent") ?? "user-agent";
            headers[name] = trackSource.userAgent;
        }
        try {
            const source = await nativePlayback.prepareSource({ sourceId, url: trackSource.url, headers, decode });
            if (this.destroyed || generation !== this.sourceGeneration || sourceId !== this.sourceId) {
                await nativePlayback.releaseSource(sourceId);
                return;
            }
            this.sourceReady = true;
            if (!decode && getUrlExt(trackSource.url) === ".m3u8") {
                const signal = this.sourceAbortController?.signal;
                if (signal) await this.loadHlsSource(trackSource.url, headers, generation, signal);
            } else {
                this.audio.src = source.url;
                this.audio.load();
                if (this.playRequested) this.startAudioPlayback();
            }
            this.publishSnapshot(true);
        } catch (error) {
            if (generation === this.sourceGeneration && !this.destroyed) this.fail(error);
        }
    }

    private async loadHlsSource(
        url: string,
        headers: Record<string, any> | null,
        generation: number,
        signal: AbortSignal,
    ) {
        try {
            const {
                default: Hls,
                Events: HlsEvents,
                XhrLoader,
            } = await import("hls.js");
            if (generation !== this.sourceGeneration || signal.aborted) {
                return;
            }
            if (!Hls.isSupported()) {
                await this.fallbackToRust(new Error("Chromium HLS playback is unavailable"));
                return;
            }

            this.destroyHls();
            let requestIndex = 0;
            const parentId = this.sourceId;
            class ForwardingHlsLoader extends XhrLoader {
                private childId = "";
                private cancelled = false;
                private readonly abortOnSignal = () => this.abort();

                constructor(config: any) {
                    super(config);
                    signal.addEventListener("abort", this.abortOnSignal, { once: true });
                }

                private release() {
                    const childId = this.childId;
                    this.childId = "";
                    if (childId) void nativePlayback.releaseSource(childId).catch(() => undefined);
                }

                load(context: any, config: any, callbacks: any) {
                    this.cancelled = false;
                    const childId = `${parentId}-hls-${++requestIndex}`;
                    this.childId = childId;
                    void nativePlayback.prepareSource({ sourceId: childId, url: context.url, headers: headers ?? undefined })
                        .then((source) => {
                            if (this.cancelled || signal.aborted) {
                                void nativePlayback.releaseSource(childId).catch(() => undefined);
                                this.release();
                                return;
                            }
                            super.load({ ...context, url: source.url }, config, {
                                ...callbacks,
                                onSuccess: (response: any, stats: any, _context: any, details: any) => {
                                    response.url = details?.getResponseHeader?.("x-baka-upstream-url") || context.url;
                                    this.release();
                                    callbacks.onSuccess(response, stats, context, details);
                                },
                                onError: (error: any, _context: any, details: any, stats: any) => {
                                    this.release();
                                    callbacks.onError(error, context, details, stats);
                                },
                                onTimeout: (stats: any, _context: any, details: any) => {
                                    this.release();
                                    callbacks.onTimeout(stats, context, details);
                                },
                                onProgress: (stats: any, _context: any, data: any, details: any) =>
                                    callbacks.onProgress(stats, context, data, details),
                            });
                        }).catch((error: unknown) => {
                            this.release();
                            if (!this.cancelled && !signal.aborted) {
                                callbacks.onError({ code: 0, text: error instanceof Error ? error.message : String(error) }, context, null);
                            }
                        });
                }

                abort() {
                    this.cancelled = true;
                    super.abort();
                    this.release();
                }

                destroy() {
                    this.cancelled = true;
                    signal.removeEventListener("abort", this.abortOnSignal);
                    super.destroy();
                    this.release();
                }
            }
            const hls = new Hls({
                loader: ForwardingHlsLoader,
            });
            const recoveryState: IHlsRecoveryState = {
                networkAttempts: 0,
                mediaAttempts: 0,
            };
            this.hls = hls;
            hls.attachMedia(this.audio);
            hls.on(HlsEvents.ERROR, (_event, error) => {
                if (generation !== this.sourceGeneration || signal.aborted) {
                    return;
                }
                switch (classifyHlsError(error, recoveryState)) {
                    case "ignore":
                        return;
                    case "restart-load":
                        recoveryState.networkAttempts++;
                        hls.startLoad();
                        return;
                    case "recover-media":
                        recoveryState.mediaAttempts++;
                        hls.recoverMediaError();
                        return;
                    case "fail":
                        this.destroyHls();
                        void this.fallbackToRust(error);
                }
            });
            hls.on(HlsEvents.MANIFEST_PARSED, () => {
                recoveryState.networkAttempts = 0;
                if (this.playRequested && generation === this.sourceGeneration) {
                    this.startAudioPlayback();
                }
            });
            hls.on(HlsEvents.FRAG_LOADED, () => {
                recoveryState.networkAttempts = 0;
                recoveryState.mediaAttempts = 0;
            });
            hls.loadSource(url);
        } catch (error) {
            if (generation === this.sourceGeneration && !signal.aborted) {
                await this.fallbackToRust(error);
            }
        }
    }

    private destroyHls() {
        if (this.hls) {
            this.hls.detachMedia();
            this.hls.destroy();
            this.hls = null;
        }
    }

    private clearTrackSource() {
        const sourceId = this.sourceId;
        this.publishSnapshot(true, { state: "none" });
        this.sourceId = "";
        this.sourceReady = false;
        this.clearSeekTimer();
        this.seekStartedAt = null;
        this.seekLanding = null;
        this.pendingSeek = null;
        this.playRequested = false;
        this.sourceAbortController?.abort();
        this.sourceAbortController = null;
        this.sourceGeneration += 1;
        this.resetPitchHistory();
        this.destroyHls();
        this.audio.pause();
        this.audio.src = "";
        this.audio.removeAttribute("src");
        this.audio.load();
        if (sourceId) void nativePlayback.releaseSource(sourceId).catch((error) => logger.logInfo("media cleanup failed", error));
    }

    destroy(): void {
        this.reset();
        this.destroyed = true;
        navigator.mediaDevices?.removeEventListener("devicechange", this.onDeviceChange);
        this.pitchShifterNode?.disconnect();
        this.mediaElementSource?.disconnect();
        this.pitchShifterNode = null;
        this.mediaElementSource = null;
        const audioContext = this.audioContext;
        audioContext?.removeEventListener?.("sinkchange", this.onDeviceChange);
        this.audioContext = null;
        this.audioGraphSetupPromise = null;
        if (audioContext && audioContext.state !== "closed") {
            void audioContext.close();
        }
    }

    pause(): void {
        this.seekStartedAt = null;
        this.seekLanding = null;
        this.playRequested = false;
        if (this.hasSource) {
            this.audio.pause();
        }
    }

    play(): void {
        this.playRequested = true;
        if (this.hasSource && this.sourceReady) {
            this.startAudioPlayback();
        }
    }

    reset(): void {
        this.clearTrackSource();
        this.playerState = PlayerState.None;
        this.trackSource = null;
        this.musicItem = null;
    }

    seekTo(seconds: number): void {
        if (!this.hasSource || !Number.isFinite(seconds)) return;
        this.seekStartedAt = performance.now();
        this.seekLanding = null;
        this.pendingSeek = Math.max(0, seconds);
        if (!this.sourceReady || this.audio.readyState === 0) return;
        // Apply the last target on seeked. Bound the wait for slow origins
        // without extending the deadline on each drag event.
        if (this.audio.seeking) {
            this.seekTimer ??= setTimeout(() => this.applyPendingSeek(), 48);
            return;
        }
        this.applyPendingSeek();
    }

    private applyPendingSeek() {
        this.clearSeekTimer();
        if (!this.sourceReady || this.audio.readyState === 0 || this.pendingSeek === null) return;
        const limit = Number.isFinite(this.audio.duration) ? this.audio.duration : Infinity;
        const target = Math.min(this.pendingSeek, limit);
        this.pendingSeek = null;
        this.audio.currentTime = target;
        this.publishSnapshot(true);
    }

    reloadTrack(options: { seekTo?: number; autoPlay?: boolean } = {}) {
        if (!this.trackSource || !this.musicItem) return false;
        const requested = options.autoPlay ?? this.playRequested;
        this.setTrackSource(this.trackSource, this.musicItem);
        if (options.seekTo !== undefined) this.seekTo(options.seekTo);
        if (requested) this.play();
        return true;
    }

    async suspendForVideo() {
        const sourceId = this.sourceId;
        this.clearTrackSource();
        this.playerState = PlayerState.Paused;
        if (sourceId) await nativePlayback.releaseSource(sourceId);
    }

    setLoop(isLoop: boolean): void {
        this.audio.loop = isLoop;
    }

    setSinkId(deviceId: string): Promise<void> {
        this.sinkId = deviceId;
        return Promise.all([
            (this.audio as HTMLAudioElement & {
                setSinkId: (id: string) => Promise<void>;
            }).setSinkId(deviceId),
            this.setAudioContextSinkId(deviceId),
        ]).then(() => undefined);
    }

    setSpeed(speed: number): void {
        this.audio.defaultPlaybackRate = speed;
        this.audio.playbackRate = speed;
    }

    setPitch(semitones: number): void {
        const normalizedSemitones = this.pitchShifterFailed
            ? 0
            : normalizePitchSemitones(semitones);
        this.pitchSemitones = normalizedSemitones;

        if (normalizedSemitones === 0 && !this.audioGraphSetupPromise) {
            this.onPitchChange?.(0);
            return;
        }

        void this.ensureAudioGraph()
            .then(() => {
                this.updatePitchParameter();
                this.onPitchChange?.(this.pitchSemitones);
                void this.resumeAudioContext().catch((error) => {
                    logger.logInfo("pitch shifter is waiting for playback", error);
                });
            })
            .catch((error) => {
                logger.logError("pitch shifter setup failed", error);
                this.pitchSemitones = 0;
                this.onPitchChange?.(0);
            });
    }

    private startAudioPlayback() {
        const generation = this.sourceGeneration;
        const start = () => {
            if (generation !== this.sourceGeneration || !this.playRequested || !this.sourceReady) return;
            void this.audio.play().catch((error) => {
                if (generation !== this.sourceGeneration || !this.playRequested) return;
                if (error?.name === "NotSupportedError") void this.fallbackToRust(error);
                else this.fail(error);
            });
        };
        if (!this.audioGraphSetupPromise && this.pitchSemitones === 0) {
            start();
            return;
        }

        void this.ensureAudioGraph()
            .then(() => this.resumeAudioContext())
            .catch((error) => logger.logError("audio graph resume failed", error))
            .finally(start);
    }

    private ensureAudioGraph(): Promise<void> {
        if (this.pitchShifterNode) {
            return Promise.resolve();
        }
        this.audioGraphSetupPromise ??= this.setupAudioGraph();
        return this.audioGraphSetupPromise;
    }

    private async setupAudioGraph() {
        const audioContext = new AudioContext({
            latencyHint: "interactive",
        }) as ISinkSelectableAudioContext;
        try {
            const workletModuleUrl = new URL(
                "./pitch-shifter.worklet.js",
                import.meta.url,
            );
            await audioContext.audioWorklet.addModule(workletModuleUrl);
            if (this.destroyed) throw new Error("Audio controller was destroyed");

            let selectedSink: string;
            do {
                selectedSink = this.sinkId;
                await audioContext.setSinkId?.(selectedSink).catch((error) => {
                    logger.logError("audio context output device setup failed", error);
                });
            } while (!this.destroyed && selectedSink !== this.sinkId);
            if (this.destroyed) throw new Error("Audio controller was destroyed");
            this.audioContext = audioContext;
            this.mediaElementSource = audioContext.createMediaElementSource(this.audio);
            this.refreshPitchOutput();
            audioContext.addEventListener?.("sinkchange", this.onDeviceChange);
        } catch (error) {
            this.audioContext = null;
            await audioContext.close().catch(voidCallback);
            this.audioGraphSetupPromise = null;
            throw error;
        }
    }

    private resetPitchHistory() {
        this.pitchShifterNode?.port.postMessage("reset");
    }

    private refreshPitchOutput() {
        const context = this.audioContext;
        const source = this.mediaElementSource;
        if (!context || !source || this.destroyed || this.pitchShifterFailed) return;
        const destination = context.destination;
        const max = destination.maxChannelCount || destination.channelCount || 2;
        const channels = [12, 8, 6, 2, 1].find(width => width <= max) ?? 1;
        if (this.pitchShifterNode && channels === this.outputChannels
            && destination.channelCount === channels) return;

        // Worklet output width is immutable. Keep the element source alive
        // across sink changes and retire callbacks from the previous node.
        const previous = this.pitchShifterNode;
        if (previous) {
            previous.onprocessorerror = null;
            previous.disconnect();
        }
        source.disconnect();
        this.pitchShifterNode = null;
        try {
            destination.channelCount = channels;
            const node = new AudioWorkletNode(context, PITCH_SHIFTER_PROCESSOR_NAME, {
                numberOfInputs: 1,
                numberOfOutputs: 1,
                outputChannelCount: [channels],
                channelCountMode: "max",
                channelInterpretation: "discrete",
            });
            this.pitchShifterNode = node;
            this.outputChannels = channels;
            node.onprocessorerror = () => {
                if (this.pitchShifterNode === node) this.bypassFailedPitch(new Error("AudioWorklet processor error"));
            };
            this.updatePitchParameter();
            source.connect(node).connect(destination);
        } catch (error) {
            this.bypassFailedPitch(error);
        }
    }

    private bypassFailedPitch(error: unknown) {
        logger.logError("pitch shifter processor failed", error instanceof Error ? error : new Error(String(error)));
        this.pitchShifterNode?.disconnect();
        this.pitchShifterNode = null;
        this.mediaElementSource?.disconnect();
        if (this.audioContext) this.mediaElementSource?.connect(this.audioContext.destination);
        this.pitchShifterFailed = true;
        this.pitchSemitones = 0;
        this.onPitchChange?.(0);
    }

    private updatePitchParameter() {
        const parameter = this.pitchShifterNode?.parameters.get(
            PITCH_SHIFTER_PARAMETER_NAME,
        );
        if (parameter && this.audioContext) {
            parameter.setValueAtTime(
                this.pitchSemitones,
                this.audioContext.currentTime,
            );
        }
    }

    private resumeAudioContext() {
        if (this.audioContext?.state === "suspended") {
            return this.audioContext.resume();
        }
        return Promise.resolve();
    }

    private setAudioContextSinkId(deviceId: string) {
        if (!this.audioContext?.setSinkId) {
            return Promise.resolve();
        }
        return this.audioContext.setSinkId(deviceId).then(() => this.refreshPitchOutput());
    }

    prepareTrack(musicItem: IMusic.IMusicItem) {
        this.musicItem = { ...musicItem };

        this.clearTrackSource();
        this.trackSource = null;
        this.playerState = PlayerState.None;
    }

    setTrackSource(trackSource: IMusic.IMusicSource, musicItem: IMusic.IMusicItem): void {
        this.clearTrackSource();
        if (!trackSource.url) {
            this.fail(new Error("mediaSource.url is empty"));
            return;
        }
        this.trackSource = trackSource;
        this.musicItem = { ...musicItem };
        this.sourceAbortController = new AbortController();
        this.sourceId = `track-${this.sourceGeneration}-${Date.now()}`;
        this.fallbackAttempted = requiresRustAudio(trackSource);
        this.playerState = PlayerState.Buffering;
        void this.activateSource(this.fallbackAttempted);
    }

    setVolume(volume: number): void {
        this.audio.volume = Math.max(0, Math.min(1, volume));
    }
}

export default AudioController;
