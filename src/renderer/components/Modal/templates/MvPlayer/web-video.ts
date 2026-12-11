import { hostApi } from "@/host-api";
import type { IMod } from "@shared/native-playback/type";
import type { INativePlaybackSnapshot, INativeVideoEvent, INativeVideoSource } from "@shared/native-playback/common";

/** One HTML media clock drives both picture and sound, including seeks and rate changes. */
export function createWebVideoPlayer(element: () => HTMLVideoElement | null, canvas: () => HTMLCanvasElement | null) {
    let sourceId = "";
    let sources: INativeVideoSource[] = [];
    let generation = 0;
    let proxyId = "";
    let pausedByUser = false;
    let nativeId = "";
    let nativeSnapshot: INativePlaybackSnapshot | undefined;
    let nativeFrameReady = false;
    let transition = Promise.resolve();
    let retirement = Promise.resolve();
    let loadingVersion = 0;
    let removeListeners = () => { /* No source has listeners yet. */ };
    const listeners = new Set<(event: INativeVideoEvent) => void>();
    const emit = (event: INativeVideoEvent) => listeners.forEach((listener) => listener(event));
    const release = async () => {
        const previousNative = nativeId;
        nativeId = "";
        nativeSnapshot = undefined;
        nativeFrameReady = false;
        const previous = proxyId;
        proxyId = "";
        const released = await Promise.allSettled([
            previousNative ? hostApi.doviClose(previousNative) : undefined,
            previous ? hostApi.videoProxyRelease(previous) : undefined,
        ]);
        const failure = released.find((result) => result.status === "rejected");
        if (failure) throw failure.reason;
    };
    const closeSession = (id: string, failure?: string) => {
        if (id !== sourceId) return retirement;
        const retired = ++generation;
        removeListeners();
        const video = element();
        if (video) {
            video.pause();
            video.removeAttribute("src");
            video.load();
        }
        sourceId = "";
        const done = Promise.allSettled([release(), transition]).then((results) => {
            const failed = results.find((result) => result.status === "rejected");
            if (generation === retired && failure) {
                emit({ sourceId: id, type: "error", error: failed ? `${failure}: ${String(failed.reason)}` : failure });
            }
            if (failed) throw failed.reason;
            if (generation === retired) emit({ sourceId: id, type: "closed" });
        });
        retirement = done;
        transition = done.catch(() => undefined);
        return done;
    };
    const loadSource = async (version: number, source: INativeVideoSource, position = 0) => {
        if (version !== generation) return;
        const video = element();
        if (!video) throw new Error("Video surface is unavailable");
        const activeSourceId = sourceId;
        removeListeners();
        video.pause();
        video.removeAttribute("src");
        video.load();
        await release();
        if (version !== generation) return;
        const urls = [source.url, ...(source.backupUrls ?? [])];
        let index = 0;
        let registered: { id: string; url: string } | undefined;
        let detectedDolbyVision = false;
        let probeError: unknown;
        for (; index < urls.length; index++) {
            try {
                registered = await hostApi.videoProxyRegister(urls[index], source.headers ?? {});
                if (version !== generation) {
                    await hostApi.videoProxyRelease(registered.id);
                    return;
                }
                proxyId = registered.id;
                detectedDolbyVision = await hostApi.doviProbe(registered.url, {});
                if (version !== generation) return;
                break;
            } catch (reason) {
                probeError = reason;
                registered = undefined;
                await release();
                if (version !== generation) return;
            }
        }
        if (!registered) throw probeError ?? new Error("MV source unavailable");
        const native = detectedDolbyVision || source.dynamicRange === "dolby-vision";
        video.style.display = native ? "none" : "block";
        const surface = canvas();
        if (surface) surface.style.display = native ? "block" : "none";
        if (native) {
            if (!surface) throw new Error("Native video canvas is unavailable");
            const opened = await hostApi.doviOpen(activeSourceId, registered.url, {}, 0);
            if (version !== generation) {
                await hostApi.doviClose(opened.id);
                return;
            }
            nativeId = opened.id;
            const page = video.ownerDocument;
            let serial = 0;
            let lastVisible: boolean | undefined;
            let reading: AbortController | undefined;
            let scheduledFrame: number | undefined;
            const stopReading = () => {
                reading?.abort();
                reading = undefined;
                if (scheduledFrame !== undefined) {
                    window.cancelAnimationFrame(scheduledFrame);
                    scheduledFrame = undefined;
                }
            };
            const reportTransportError = (reason: unknown) => {
                if (version === generation) {
                    const message = reason instanceof Error ? reason.message : String(reason);
                    void closeSession(activeSourceId, message).catch(() => undefined);
                }
            };
            let lastFrame = 0;
            let since = "";
            const poll = async (controller: AbortController) => {
                while (!controller.signal.aborted) {
                    const response = await fetch(`${opened.url}?after=${lastFrame}${since}`, { signal: controller.signal, cache: "no-store" });
                    if (controller.signal.aborted) return;
                    if (!response.ok) throw new Error(`Native video transport failed (${response.status})`);
                    const revision = response.headers.get("x-video-revision");
                    if (!revision || !/^\d+$/.test(revision)) throw new Error("Native video revision is invalid");
                    since = `&since=${revision}`;
                    const snapshotText = response.headers.get("x-video-snapshot");
                    if (!snapshotText) throw new Error("Native video snapshot is missing");
                    const snapshot = JSON.parse(snapshotText) as INativePlaybackSnapshot;
                    if (snapshot.state === "error") throw new Error(snapshot.error ?? "Native video playback failed");
                    if (response.status !== 204) {
                        const width = Number(response.headers.get("x-frame-width"));
                        const height = Number(response.headers.get("x-frame-height"));
                        if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0 || width * height > 4096 * 2160) {
                            throw new Error("Native video frame dimensions are invalid");
                        }
                        const pixels = await response.arrayBuffer();
                        if (controller.signal.aborted) return;
                        if (pixels.byteLength !== width * height * 4) throw new Error("Native video frame size is invalid");
                        if (surface.width !== width || surface.height !== height) {
                            surface.width = width;
                            surface.height = height;
                        }
                        const context = surface.getContext("2d", { alpha: false });
                        if (!context) throw new Error("Native video canvas is unavailable");
                        context.putImageData(new ImageData(new Uint8ClampedArray(pixels), width, height), 0, 0);
                        surface.style.visibility = "visible";
                        nativeFrameReady = true;
                        lastFrame = Number(response.headers.get("x-frame-id"));
                    }
                    nativeSnapshot = snapshot;
                    emit({ sourceId, type: "snapshot", snapshot });
                    if (snapshot.state === "playing" && !snapshot.ended && version === generation && !controller.signal.aborted) {
                        scheduledFrame = window.requestAnimationFrame(() => {
                            scheduledFrame = undefined;
                            read(controller);
                        });
                        return;
                    }
                }
            };
            const read = (controller: AbortController) => {
                void poll(controller).catch((reason) => {
                    if (!controller.signal.aborted) reportTransportError(reason);
                });
            };
            const syncVisibility = () => {
                const visible = !page.hidden;
                if (visible === lastVisible) return;
                lastVisible = visible;
                const update = ++serial;
                stopReading();
                surface.style.visibility = "hidden";
                nativeFrameReady = false;
                void hostApi.doviCommand(opened.id, { operation: "visibility", sourceId: activeSourceId, serial: update, visible }).then(() => {
                    if (version === generation && serial === update && visible) {
                        since = "";
                        reading = new AbortController();
                        read(reading);
                    }
                }, (reason) => {
                    if (serial === update) reportTransportError(reason);
                });
            };
            removeListeners = () => {
                page.removeEventListener("visibilitychange", syncVisibility);
                stopReading();
            };
            page.addEventListener("visibilitychange", syncVisibility);
            syncVisibility();
            if (position > 0) await hostApi.doviCommand(opened.id, { operation: "seek", sourceId: activeSourceId, seconds: position });
            if (version !== generation) return;
            await hostApi.doviCommand(opened.id, { operation: pausedByUser ? "pause" : "play", sourceId: activeSourceId });
            if (version !== generation) return;
            await hostApi.doviCommand(opened.id, { operation: "volume", sourceId: activeSourceId, volume: video.volume });
            if (version !== generation) return;
            if (video.defaultPlaybackRate !== 1) await hostApi.doviCommand(opened.id, { operation: "speed", sourceId: activeSourceId, speed: video.defaultPlaybackRate });
            return;
        }
        let initialAssignment = true;
        let resumeAt = position;
        const snapshot = () => {
            if (version !== generation) return;
            emit({ sourceId, type: "snapshot", snapshot: {
                sourceId,
                currentTime: Number.isFinite(video.currentTime) ? video.currentTime : 0,
                duration: Number.isFinite(video.duration) ? video.duration : 0,
                volume: video.muted ? 0 : video.volume,
                speed: video.playbackRate,
                ended: video.ended,
                state: video.paused ? "paused" : video.readyState < 3 ? "buffering" : "playing",
            } });
        };
        const reportError = (reason: unknown) => {
            if (version === generation) emit({ sourceId, type: "error", error:
                reason instanceof Error ? reason.message : "Video playback failed" });
        };
        const play = () => {
            if (!pausedByUser) void video.play().catch((reason) => {
                if (!pausedByUser) reportError(reason);
            });
            else snapshot();
        };
        const metadata = () => {
            if (resumeAt > 0) video.currentTime = Number.isFinite(video.duration)
                ? Math.min(resumeAt, video.duration) : resumeAt;
            play();
        };
        const assign = async () => {
            const url = urls[index];
            // A loopback source supplies plugin headers and preserves HTTP Range seeking.
            const nextSource = initialAssignment ? registered : await hostApi.videoProxyRegister(url, source.headers ?? {});
            initialAssignment = false;
            if (!nextSource) throw new Error("MV source unavailable");
            if (version !== generation) {
                await hostApi.videoProxyRelease(nextSource.id);
                return;
            }
            proxyId = nextSource.id;
            video.src = nextSource.url;
            video.load();
        };
        const failed = () => {
            if (version !== generation) return;
            resumeAt = video.currentTime || resumeAt;
            if (++index < urls.length) {
                void release().then(assign).catch(reportError);
            } else {
                reportError(new Error(`Video playback failed (media error ${video.error?.code ?? "unknown"}). The system WebView may not support this codec.`));
            }
        };
        const events = ["loadeddata", "timeupdate", "durationchange", "playing", "pause", "waiting", "seeking", "seeked", "ended", "volumechange", "ratechange"];
        events.forEach((event) => video.addEventListener(event, snapshot));
        video.addEventListener("loadedmetadata", metadata);
        video.addEventListener("error", failed);
        removeListeners = () => {
            events.forEach((event) => video.removeEventListener(event, snapshot));
            video.removeEventListener("loadedmetadata", metadata);
            video.removeEventListener("error", failed);
        };
        await assign();
    };
    const load = (source: INativeVideoSource, position = 0, paused = false) => {
        const version = ++generation;
        loadingVersion = version;
        pausedByUser = paused;
        removeListeners();
        const next = transition.then(() => loadSource(version, source, position)).catch((reason) => {
            if (version === generation) throw reason;
        });
        transition = next.catch(() => undefined);
        return next.finally(() => {
            if (loadingVersion === version) loadingVersion = 0;
        });
    };
    const player: Pick<IMod, "prepareVideoOverlay" | "openVideo" | "updateVideoSources" | "selectVideoSource" | "videoCommand" | "updateVideoSurface" | "closeVideo" | "onVideoEvent"> = {
        prepareVideoOverlay: () => retirement,
        openVideo: async (request) => {
            sourceId = request.sourceId;
            sources = request.sources;
            const source = sources.find((item) => item.key === request.initialSourceKey);
            if (!source) throw new Error("MV source unavailable");
            const video = element();
            if (video) video.volume = Math.max(0, Math.min(1, request.volume));
            await load(source);
        },
        updateVideoSources: async (request) => {
            if (sourceId === request.sourceId) sources = request.sources;
        },
        selectVideoSource: async (request) => {
            if (sourceId !== request.sourceId) return;
            const source = sources.find((item) => item.key === request.sourceKey);
            if (!source) throw new Error("MV source unavailable");
            await load(source, nativeSnapshot?.currentTime ?? element()?.currentTime, nativeSnapshot
                ? pausedByUser || nativeSnapshot.ended : pausedByUser);
        },
        videoCommand: async (command) => {
            const video = element();
            if (!video || command.sourceId !== sourceId) return;
            if (command.operation === "pause") pausedByUser = true;
            if (command.operation === "play") pausedByUser = false;
            if (nativeId) {
                if (command.operation === "volume") video.volume = command.volume;
                if (command.operation === "speed") {
                    video.defaultPlaybackRate = command.speed;
                    video.playbackRate = command.speed;
                }
                await hostApi.doviCommand(nativeId, command);
                return;
            }
            switch (command.operation) {
                case "play": if (!loadingVersion) await video.play(); break;
                case "pause": pausedByUser = true; video.pause(); break;
                case "seek": video.currentTime = Math.max(0, command.seconds); break;
                case "volume": video.volume = Math.max(0, Math.min(1, command.volume)); break;
                case "speed":
                    video.defaultPlaybackRate = command.speed;
                    video.playbackRate = command.speed;
                    break;
            }
        },
        updateVideoSurface: async () => { /* The media element shares the WebView compositor. */ },
        closeVideo: (id) => closeSession(id),
        onVideoEvent: (listener) => {
            listeners.add(listener);
            return () => {
                listeners.delete(listener); 
            };
        },
    };
    return { ...player,
        ownsSource: (id: string) => id === sourceId,
        get hasFrame() {
            return nativeId ? nativeFrameReady : (element()?.readyState ?? 0) >= 2; 
        },
    };
}
