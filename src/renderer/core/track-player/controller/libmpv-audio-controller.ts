import { getDefaultAlbumCover } from "@/renderer/utils/default-album-cover";
import { PlayerState } from "@/common/constant";
import nativePlayback from "@shared/native-playback/renderer";
import type { INativePlaybackSnapshot } from "@shared/native-playback/common";
import logger from "@shared/logger/renderer";
import type { IAudioController } from "@/types/audio-controller";
import { normalizePitchSemitones } from "./pitch-shifter";
import { normalizeNativeSourceUrl } from "../plugin-media";
import { ErrorReason } from "../enum";
import ControllerBase from "./controller-base";
import { toast } from "react-toastify";
import { toError } from "@/common/error-util";

class LibmpvAudioController extends ControllerBase implements IAudioController {
    private readonly removeSnapshotListener: () => void;
    private sourceGeneration = 0;
    private sourceId = "";
    private sourceAssigned = false;
    private sourceLoaded = false;
    /** Kept so the current track can be re-opened after an output device change. */
    private trackSource: IMusic.IMusicSource | null = null;
    private destroyed = false;
    private playRequested = false;
    private pendingSeek: number | null = null;
    private lastProgress: { currentTime: number; duration: number } | null = null;
    private volume = 1;
    private speed = 1;
    private pitch = 0;
    private loop = false;
    private sinkId = "";
    /** Windows WASAPI exclusive mode preference (applied by the native audio backend). */
    private audioExclusive = false;
    private _playerState = PlayerState.None;

    public musicItem: IMusic.IMusicItem | null = null;

    get hasSource() {
        return this.sourceAssigned;
    }

    get playerState() {
        return this._playerState;
    }

    set playerState(value: PlayerState) {
        if (value !== this._playerState) {
            this._playerState = value;
            this.onPlayerStateChanged?.(value);
        }
    }

    constructor() {
        super();
        this.removeSnapshotListener = nativePlayback.onSnapshot(
            (snapshot) => this.handleNativeSnapshot(snapshot),
        );
    }

    private updateMediaSession(musicItem: IMusic.IMusicItem) {
        navigator.mediaSession.metadata = new MediaMetadata({
            title: musicItem.title,
            artist: musicItem.artist,
            album: musicItem.album,
            artwork: [{
                src: musicItem.coverImg ?? musicItem.artwork ?? getDefaultAlbumCover(),
            }],
        });
    }

    private isCurrentSource(generation: number, sourceId: string) {
        return !this.destroyed
            && generation === this.sourceGeneration
            && sourceId === this.sourceId;
    }

    private async stopNativeSource(sourceId: string) {
        if (sourceId) {
            await nativePlayback.command({ operation: "stop", sourceId });
        }
    }

    private runNativeCommand(
        command: Parameters<typeof nativePlayback.command>[0],
        reportError = true,
    ) {
        return nativePlayback.command(command).catch((error) => {
            if (reportError && command.sourceId === this.sourceId) {
                logger.logError("Native playback command failed", error);
                this.onError?.(ErrorReason.EmptyResource, error);
            }
            throw error;
        });
    }

    private normalizeSourceUrl(url: string) {
        return normalizeNativeSourceUrl(url);
    }

    private normalizeHeaders(trackSource: IMusic.IMusicSource) {
        const headers = { ...(trackSource.headers ?? {}) };
        if (trackSource.userAgent) {
            const existingName = Object.keys(headers).find(
                (name) => name.toLocaleLowerCase("en-US") === "user-agent",
            );
            headers[existingName ?? "user-agent"] = trackSource.userAgent;
        }
        return Object.keys(headers).length ? headers : undefined;
    }

    private async activateNative(
        trackSource: IMusic.IMusicSource,
        generation: number,
        sourceId: string,
    ) {
        if (!this.isCurrentSource(generation, sourceId)) {
            return;
        }
        const url = this.normalizeSourceUrl(trackSource.url as string);
        await this.runNativeCommand({
            operation: "load",
            sourceId,
            url,
            headers: this.normalizeHeaders(trackSource),
        });
        if (!this.isCurrentSource(generation, sourceId)) {
            return;
        }
        this.sourceLoaded = true;
        await this.runNativeCommand({ operation: "volume", sourceId, volume: this.volume });
        await this.runNativeCommand({ operation: "speed", sourceId, speed: this.speed });
        await this.runNativeCommand({ operation: "loop", sourceId, enabled: this.loop });
        if (this.pitch !== 0) {
            try {
                await this.runNativeCommand({
                    operation: "pitch",
                    sourceId,
                    semitones: this.pitch,
                }, false);
            } catch (error) {
                logger.logError("Native pitch control failed", error);
                toast.error(toError(error).message);
                this.pitch = 0;
                this.onPitchChange?.(0);
            }
        }
        // Always send it: an empty id means "auto", and skipping the command
        // would leave the audio backend pinned to a previously selected device.
        await this.runNativeCommand({
            operation: "output-device",
            sourceId,
            deviceId: this.sinkId,
        }, false);
        // Re-apply exclusive after load so runtime toggles survive track changes.
        if (this.audioExclusive) {
            await this.runNativeCommand({
                operation: "audio-exclusive",
                sourceId,
                enabled: true,
            }, false).catch((error) => {
                logger.logError("WASAPI exclusive mode failed to apply", error);
                toast.error(toError(error).message);
            });
        }
        if (this.pendingSeek !== null) {
            await this.runNativeCommand({
                operation: "seek",
                sourceId,
                seconds: this.pendingSeek,
            });
            this.pendingSeek = null;
        }
        if (this.playRequested) {
            await this.runNativeCommand({ operation: "play", sourceId });
        } else {
            this.playerState = PlayerState.Paused;
        }
    }

    private handleNativeSnapshot(snapshot: INativePlaybackSnapshot) {
        if (!this.sourceAssigned || snapshot.sourceId !== this.sourceId) {
            return;
        }
        if (snapshot.audioDeviceRemoved || snapshot.audioDeviceAdded) {
            this.onAudioDevicesChanged?.({
                removed: !!snapshot.audioDeviceRemoved,
                added: !!snapshot.audioDeviceAdded,
            });
        }
        switch (snapshot.state) {
            case "none":
                this.playerState = PlayerState.None;
                navigator.mediaSession.playbackState = "none";
                break;
            case "buffering":
                this.playerState = PlayerState.Buffering;
                break;
            case "playing":
                this.playerState = PlayerState.Playing;
                navigator.mediaSession.playbackState = "playing";
                break;
            case "paused":
                this.playerState = PlayerState.Paused;
                navigator.mediaSession.playbackState = "paused";
                break;
            case "error":
                this.playerState = PlayerState.Paused;
                navigator.mediaSession.playbackState = "paused";
                // A dead output device is not a broken track: reporting it as a
                // media error would make the queue skip through every song.
                this.onError?.(
                    snapshot.errorKind === "audio-device"
                        ? ErrorReason.AudioDeviceUnavailable
                        : ErrorReason.EmptyResource,
                    new Error(snapshot.error ?? "libmpv playback error"),
                );
                return;
        }
        if (snapshot.duration > 0 || snapshot.currentTime > 0) {
            const progress = {
                currentTime: snapshot.currentTime,
                duration: snapshot.duration || Infinity,
            };
            if (
                this.lastProgress?.currentTime !== progress.currentTime
                || this.lastProgress.duration !== progress.duration
            ) {
                this.lastProgress = progress;
                this.onProgressUpdate?.(progress);
            }
        }
        if (snapshot.ended) {
            this.playRequested = false;
            this.onEnded?.();
        }
    }

    prepareTrack(musicItem: IMusic.IMusicItem) {
        const oldSourceId = this.sourceId;
        this.sourceGeneration += 1;
        this.sourceId = "";
        this.sourceAssigned = false;
        this.sourceLoaded = false;
        this.playRequested = false;
        this.pendingSeek = null;
        this.trackSource = null;
        this.musicItem = { ...musicItem };
        this.updateMediaSession(musicItem);
        this.playerState = PlayerState.None;
        void this.stopNativeSource(oldSourceId).catch((error) => {
            logger.logInfo("Stale native source cleanup finished with an error", error);
        });
    }

    setTrackSource(trackSource: IMusic.IMusicSource, musicItem: IMusic.IMusicItem) {
        if (!trackSource.url) {
            this.onError?.(ErrorReason.EmptyResource, new Error("mediaSource.url is empty"));
            return;
        }
        const oldSourceId = this.sourceId;
        const generation = ++this.sourceGeneration;
        const sourceId = `track-${generation}-${Date.now()}`;
        this.sourceId = sourceId;
        this.lastProgress = null;
        this.sourceAssigned = true;
        this.sourceLoaded = false;
        this.playRequested = false;
        this.pendingSeek = null;
        this.trackSource = trackSource;
        this.musicItem = { ...musicItem };
        this.updateMediaSession(musicItem);
        void this.stopNativeSource(oldSourceId).catch(() => undefined);
        this.playerState = PlayerState.Buffering;
        void this.activateNative(trackSource, generation, sourceId).catch(() => {
            if (this.isCurrentSource(generation, sourceId)) {
                this.sourceLoaded = false;
                this.playerState = PlayerState.Paused;
            }
        });
    }

    /**
     * Re-open the current track, e.g. after the audio backend dropped it because the output
     * device disappeared. Returns false when there is nothing to restore.
     *
     * `autoPlay` defaults to whether playback was requested before the reload:
     * an error already forced `playerState` to Paused, so the caller cannot tell.
     */
    reloadTrack(options: { seekTo?: number; autoPlay?: boolean } = {}) {
        const trackSource = this.trackSource;
        const musicItem = this.musicItem;
        if (!trackSource || !musicItem) {
            return false;
        }
        const { seekTo } = options;
        const autoPlay = options.autoPlay ?? this.playRequested;
        this.setTrackSource(trackSource, musicItem);
        if (typeof seekTo === "number" && Number.isFinite(seekTo) && seekTo > 0) {
            this.seekTo(seekTo);
        }
        if (autoPlay) {
            this.play();
        }
        return true;
    }

    async suspendForVideo() {
        const oldSourceId = this.sourceId;
        this.sourceGeneration += 1;
        this.sourceId = "";
        this.sourceAssigned = false;
        this.sourceLoaded = false;
        this.playRequested = false;
        this.pendingSeek = null;
        this.playerState = PlayerState.Paused;
        navigator.mediaSession.playbackState = "paused";
        await this.stopNativeSource(oldSourceId).catch((error) => {
            logger.logInfo("Native audio suspension finished with an error", error);
        });
    }

    play() {
        this.playRequested = true;
        if (this.sourceLoaded) {
            this.playerState = PlayerState.Buffering;
            void this.runNativeCommand({ operation: "play", sourceId: this.sourceId }).catch(() => undefined);
        } else if (this.sourceAssigned) {
            this.playerState = PlayerState.Buffering;
        }
    }

    pause() {
        this.playRequested = false;
        if (this.sourceLoaded) {
            void this.runNativeCommand({ operation: "pause", sourceId: this.sourceId }).catch(() => undefined);
            this.playerState = PlayerState.Paused;
        } else if (this.sourceAssigned) {
            this.playerState = PlayerState.Paused;
        }
    }

    seekTo(seconds: number) {
        if (!this.sourceAssigned || !Number.isFinite(seconds)) {
            return;
        }
        const normalized = Math.max(0, seconds);
        if (this.sourceLoaded) {
            void this.runNativeCommand({
                operation: "seek",
                sourceId: this.sourceId,
                seconds: normalized,
            }).catch(() => undefined);
        } else {
            this.pendingSeek = normalized;
        }
    }

    setVolume(volume: number) {
        this.volume = Math.min(1, Math.max(0, volume));
        if (this.sourceLoaded) {
            void this.runNativeCommand({
                operation: "volume",
                sourceId: this.sourceId,
                volume: this.volume,
            }).catch(() => undefined);
        }
        this.onVolumeChange?.(this.volume);
    }

    setSpeed(speed: number) {
        this.speed = speed;
        if (this.sourceLoaded) {
            void this.runNativeCommand({
                operation: "speed",
                sourceId: this.sourceId,
                speed,
            }).catch(() => undefined);
        }
        this.onSpeedChange?.(speed);
    }

    setPitch(semitones: number) {
        this.pitch = normalizePitchSemitones(semitones);
        this.onPitchChange?.(this.pitch);
        if (!this.sourceLoaded) {
            return;
        }
        void this.runNativeCommand({
            operation: "pitch",
            sourceId: this.sourceId,
            semitones: this.pitch,
        }, false).catch((error) => {
            logger.logError("Native pitch control failed", error);
            toast.error(toError(error).message);
            this.pitch = 0;
            this.onPitchChange?.(0);
        });
    }

    setLoop(isLoop: boolean) {
        this.loop = isLoop;
        if (this.sourceLoaded) {
            void this.runNativeCommand({
                operation: "loop",
                sourceId: this.sourceId,
                enabled: isLoop,
            }).catch(() => undefined);
        }
    }

    async setSinkId(deviceId: string) {
        this.sinkId = deviceId;
        if (this.sourceLoaded) {
            // Not a media failure: never surface device switching as a track error.
            await this.runNativeCommand({
                operation: "output-device",
                sourceId: this.sourceId,
                deviceId,
            }, false);
        }
    }

    async setAudioExclusive(enabled: boolean) {
        const next = !!enabled;
        if (next === this.audioExclusive) {
            return;
        }
        const previous = this.audioExclusive;
        this.audioExclusive = next;
        // Always send: host allows exclusive/device ops without a loaded track.
        try {
            await this.runNativeCommand({
                operation: "audio-exclusive",
                sourceId: this.sourceId,
                enabled: this.audioExclusive,
            }, false);
        } catch (error) {
            this.audioExclusive = previous;
            throw error;
        }
    }

    reset() {
        const oldSourceId = this.sourceId;
        this.sourceGeneration += 1;
        this.sourceId = "";
        this.sourceAssigned = false;
        this.sourceLoaded = false;
        this.playRequested = false;
        this.pendingSeek = null;
        this.trackSource = null;
        this.musicItem = null;
        navigator.mediaSession.metadata = null;
        navigator.mediaSession.playbackState = "none";
        this.playerState = PlayerState.None;
        void this.stopNativeSource(oldSourceId).catch(() => undefined);
    }

    destroy() {
        if (this.destroyed) {
            return;
        }
        this.destroyed = true;
        this.removeSnapshotListener();
        this.reset();
    }
}

export default LibmpvAudioController;
