import PluginManager from "@shared/plugin-manager/renderer";
import logger from "@shared/logger/renderer";
import AppConfig from "@shared/app-config/renderer";
import { i18n } from "@shared/i18n/renderer";
import { getQualityOrder } from "@/common/media-util";
import {
    bindMediaToPlugin,
    cachePrefetchedMediaSource,
    getMediaPluginDelegate,
    getPrefetchedMediaSourceRevision,
} from "@renderer/core/track-player/plugin-media";

const durations = new Map([["cc.baka.qq", 6], ["cc.baka.kg", 3], ["cc.baka.kw", 3], ["cc.baka.wy", 3]]);
export function recognitionProviders() {
    return PluginManager.getSortedSupportedPlugin("recognition.identify")
        .filter(plugin => plugin.kind === "provider" && durations.has(plugin.id));
}
export function recognitionSeconds(id: string) {
    return durations.get(id) ?? 3;
}
export const RECOGNIZE_SAMPLE_RATE = 8_000;
export const RECOGNIZE_CANCELLED = "识别已取消";

export interface RecognizeMatch {
    musicItem: IMusic.IMusicItem;
    confidence: number;
    platform: string;
    hydrated?: boolean;
}

interface CaptureOptions {
    id: string;
    source: "system" | "mic";
    devices?: MediaDevices;
    keepAlive?: boolean;
    progress?: (seconds: number, level: number) => void;
}

let loopback: MediaStream | undefined;
export function releaseRecognitionStream() {
    loopback?.getTracks().forEach(track => track.stop());
    loopback = undefined;
}

let recognitionGeneration = 0;
let activeCapture: {
    stop: () => void;
} | null = null;

function createRecognitionGuard() {
    const generation = recognitionGeneration;
    return () => {
        if (generation !== recognitionGeneration) throw new Error(RECOGNIZE_CANCELLED);
    };
}

function toBase64(bytes: Uint8Array) {
    let binary = "";
    const chunkSize = 0x8000;
    for (let offset = 0; offset < bytes.length; offset += chunkSize) {
        binary += String.fromCharCode(...bytes.subarray(offset, offset + chunkSize));
    }
    return btoa(binary);
}

function downsampleToPcm(samples: Float32Array, inputRate: number) {
    const ratio = inputRate / RECOGNIZE_SAMPLE_RATE;
    const outputLength = Math.max(1, Math.floor(samples.length / ratio));
    const pcm = new Int16Array(outputLength);
    for (let index = 0; index < outputLength; index++) {
        const start = Math.floor(index * ratio);
        const end = Math.min(samples.length, Math.max(start + 1, Math.floor((index + 1) * ratio)));
        let sum = 0;
        for (let sourceIndex = start; sourceIndex < end; sourceIndex++) {
            sum += samples[sourceIndex];
        }
        const sample = Math.max(-1, Math.min(1, sum / (end - start)));
        pcm[index] = sample < 0 ? sample * 0x8000 : sample * 0x7fff;
    }
    return new Uint8Array(pcm.buffer);
}

function captureAudio(options: CaptureOptions, seconds: number): Promise<Uint8Array> {
    return new Promise((resolve, reject) => {
        let stream: MediaStream | undefined;
        let context: AudioContext | undefined;
        let source: MediaStreamAudioSourceNode | undefined;
        let processor: ScriptProcessorNode | undefined;
        let silence: GainNode | undefined;
        let timer: number | undefined;
        let stopped = false;
        let samples: Float32Array;
        let offset = 0;
        const stopTracks = () => stream?.getTracks().forEach((track) => track.stop());
        const finish = (error?: Error) => {
            if (stopped) return;
            stopped = true;
            if (timer !== undefined) window.clearTimeout(timer);
            if (processor) processor.onaudioprocess = null;
            source?.disconnect();
            processor?.disconnect();
            silence?.disconnect();
            if (stream !== loopback) stopTracks();
            if (context) void context.close().catch(() => undefined);
            if (activeCapture === capture) activeCapture = null;
            if (error) {
                reject(error);
                return;
            }
            if (!context || offset < samples.length || !samples.some(value => Math.abs(value) >= 8 / 32768)) {
                reject(new Error(i18n.t("song_recognition.empty_audio")));
                return;
            }
            resolve(downsampleToPcm(samples, context.sampleRate));
        };
        const capture = { stop: () => finish(new Error(RECOGNIZE_CANCELLED)) };
        activeCapture = capture;
        // Capture can be cancelled while the chooser or AudioContext.resume is pending.
        void (async () => {
            const devices = options.devices ?? navigator.mediaDevices;
            if (options.source === "mic") releaseRecognitionStream();
            if (loopback?.getAudioTracks().some(track => track.readyState === "ended")) releaseRecognitionStream();
            if (!devices) throw new Error(i18n.t("song_recognition.capture_unavailable"));
            stream = options.source === "mic"
                ? await devices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: false }, video: false })
                : loopback ?? await devices.getDisplayMedia({
                    video: { width: 2, height: 2, frameRate: 1 },
                    audio: true,
                });
            if (stopped) {
                stopTracks();
                return;
            }
            if (!stream.getAudioTracks().length) {
                throw new Error(i18n.t("song_recognition.no_audio_track"));
            }
            if (options.source === "system" && options.keepAlive) {
                loopback = stream;
                // Never retain display frames while waiting for another recognition.
                stream.getVideoTracks?.().forEach(track => track.stop());
            }
            const AudioContextCtor = window.AudioContext
                ?? (window as typeof window & { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
            if (!AudioContextCtor) throw new Error(i18n.t("song_recognition.processing_unavailable"));
            context = new AudioContextCtor();
            samples = new Float32Array(context.sampleRate * seconds);
            source = context.createMediaStreamSource(stream);
            processor = context.createScriptProcessor(4096, 1, 1);
            silence = context.createGain();
            silence.gain.value = 0;
            processor.onaudioprocess = (event) => {
                if (stopped) return;
                const input = event.inputBuffer.getChannelData(0).subarray(0, samples.length - offset);
                samples.set(input, offset);
                offset += input.length;
                let peak = 0;
                for (const sample of input) peak = Math.max(peak, Math.abs(sample));
                options.progress?.(offset / samples.length * seconds, peak);
                if (offset === samples.length) finish();
            };
            source.connect(processor);
            processor.connect(silence);
            silence.connect(context.destination);
            await context.resume();
            if (!stopped) timer = window.setTimeout(() => finish(), (seconds + 4) * 1000);
        })().catch((error: unknown) => finish(error instanceof Error ? error : new Error(String(error))));
    });
}

function normalizeMatch(
    item: IPlugin.IRecognizeItem,
    plugin: IPlugin.IPluginDelegate,
): RecognizeMatch | null {
    const raw = item && typeof item === "object" ? item as Record<string, unknown> : {};
    const title = String(raw.title ?? raw.name ?? raw.songname ?? "").trim();
    const artist = String(raw.artist ?? raw.singer ?? raw.singername ?? raw.author_name ?? "").trim();
    const id = raw.id;
    if (!title || !((typeof id === "string" && id.length > 0) || (typeof id === "number" && Number.isFinite(id)))) return null;
    const platform = plugin.platform;
    const duration = Number(raw.duration ?? 0);
    const musicItem = bindMediaToPlugin({
        ...raw,
        id,
        platform,
        title,
        artist,
        ...(Number.isFinite(duration) && duration > 0 ? { duration } : {}),
        ...(raw.album !== undefined ? { album: String(raw.album) } : {}),
        ...(raw.artwork !== undefined ? { artwork: String(raw.artwork) } : {}),
    } as unknown as IMusic.IMusicItem, plugin);
    const confidenceRaw = Number(raw.confidence);
    return {
        musicItem,
        confidence: Number.isFinite(confidenceRaw) ? Math.max(0, Math.min(1, confidenceRaw)) : 0,
        platform,
    };
}

function pickString(...values: unknown[]) {
    for (const value of values) {
        const text = String(value ?? "").trim();
        if (text) return text;
    }
    return "";
}

async function hydrateRecognizeMatch(
    match: RecognizeMatch,
    plugin: IPlugin.IPluginDelegate,
    assertCurrent: () => void,
): Promise<RecognizeMatch> {
    const revision = getPrefetchedMediaSourceRevision();
    let musicItem = match.musicItem;
    try {
        const musicInfo = await PluginManager.invoke(plugin, "entities.get", { entity: musicItem });
        assertCurrent();
        if (musicInfo && typeof musicInfo === "object") {
            const info = musicInfo as Record<string, unknown>;
            musicItem = bindMediaToPlugin({
                ...musicItem,
                ...info,
                ...(pickString(info.hash, musicItem.hash)
                    ? { hash: pickString(info.hash, musicItem.hash) }
                    : {}),
                id: musicItem.id,
                platform: plugin.platform,
                title: pickString(info.title, musicItem.title),
                artist: pickString(info.artist, musicItem.artist),
                ...(pickString(info.album, musicItem.album)
                    ? { album: pickString(info.album, musicItem.album) }
                    : {}),
            } as IMusic.IMusicItem, plugin);
        }
    } catch (error) {
        assertCurrent();
        logger.logError(
            `[Recognize] ${plugin.platform} music info failed`,
            error instanceof Error ? error : new Error(String(error)),
        );
    }

    // Resolve the same quality order used by TrackPlayer. The first valid
    // source is cached for the play button, avoiding a second vkey request.
    const defaultQuality = AppConfig.getConfig("playMusic.defaultQuality") ?? "128k";
    const fallbackMode = AppConfig.getConfig("playMusic.whenQualityMissing") ?? "lower";
    const qualityOrder = PluginManager.filterMediaQualityOrder(
        musicItem,
        getQualityOrder(defaultQuality, fallbackMode),
    );
    let hydrated = false;
    for (const quality of qualityOrder.length ? qualityOrder : [defaultQuality]) {
        assertCurrent();
        if (revision !== getPrefetchedMediaSourceRevision()) return { ...match, hydrated: false };
        try {
            const mediaSource = await PluginManager.invoke(plugin, "media.resolve", { entity: musicItem, quality: quality });
            assertCurrent();
            if (mediaSource?.url) {
                hydrated = true;
                cachePrefetchedMediaSource(musicItem, quality, mediaSource, revision);
                break;
            }
        } catch (error) {
            assertCurrent();
            logger.logError(
                `[Recognize] ${plugin.platform} ${quality} source failed`,
                error instanceof Error ? error : new Error(String(error)),
            );
        }
    }

    return {
        ...match,
        musicItem,
        platform: plugin.platform,
        hydrated: hydrated && revision === getPrefetchedMediaSourceRevision(),
    };
}

/** Fetch full quality metadata and pre-resolve a source for the selected row. */
export async function prepareRecognizeMatchForPlayback(
    match: RecognizeMatch,
    assertCurrent: () => void = createRecognitionGuard(),
): Promise<RecognizeMatch> {
    assertCurrent();
    if (match.hydrated) {
        return match;
    }
    const delegate = getMediaPluginDelegate(match.musicItem);
    const resolvedPlugin = PluginManager.getPluginByHash(delegate.id ?? delegate.hash ?? match.platform);
    return resolvedPlugin
        ? hydrateRecognizeMatch(match, resolvedPlugin, assertCurrent)
        : match;
}

export async function recognizeSystemAudio(options?: CaptureOptions): Promise<RecognizeMatch[]> {
    cancelRecognizeSystemAudio();
    const assertCurrent = createRecognitionGuard();
    const plugins = recognitionProviders();
    const plugin = options ? plugins.find(item => item.id === options.id) : plugins[0];
    if (!plugin) throw new Error(i18n.t("song_recognition.no_plugin"));
    const seconds = recognitionSeconds(plugin.id);
    const pcm = await captureAudio(options ?? { id: plugin.id, source: "system" }, seconds);
    assertCurrent();
    const payload = plugin.id === "cc.baka.wy"
        ? { audioFP: await (await import("./recognition-fingerprint")).fingerprint(pcm), duration: seconds }
        : { audioBase64: toBase64(pcm), format: "s16le", sampleRate: RECOGNIZE_SAMPLE_RATE, channels: 1 };
    assertCurrent();
    const matches: RecognizeMatch[] = [];
    try {
        const result = await PluginManager.invoke(plugin, "recognition.identify", { payload });
        assertCurrent();
        if (!Array.isArray(result?.candidates)) throw new Error(i18n.t("song_recognition.failed"));
        for (const item of result.candidates) {
            const match = normalizeMatch(item, plugin);
            if (match) matches.push(match);
        }
    } catch (error) {
        assertCurrent();
        logger.logError(`[Recognize] ${plugin.platform} failed`, error instanceof Error ? error : new Error(String(error)));
        throw error;
    }
    const deduped = new Map<string, RecognizeMatch>();
    for (const match of matches) {
        const key = JSON.stringify([match.platform, match.musicItem.id]);
        const previous = deduped.get(key);
        if (!previous || match.confidence > previous.confidence) deduped.set(key, match);
    }
    const orderedMatches = [...deduped.values()].sort((a, b) => b.confidence - a.confidence);
    if (!orderedMatches.length) {
        return [];
    }

    // Resolve metadata and a playable source only for the highest-confidence
    // match.  Recognition can return many near-duplicates; resolving every
    // row at once causes a burst of short-lived URL requests and noisy plugin
    // errors.  Remaining rows are hydrated lazily when the user selects one.
    assertCurrent();
    const bestMatch = orderedMatches[0];
    const hydratedBest = await prepareRecognizeMatchForPlayback(bestMatch, assertCurrent);
    assertCurrent();
    return [hydratedBest, ...orderedMatches.slice(1)];
}

export function cancelRecognizeSystemAudio() {
    recognitionGeneration += 1;
    activeCapture?.stop();
    activeCapture = null;
}
