import { useEffect, useRef, useState } from "react";
import { MeshGradientRenderer } from "@amll-core/bg-render/mesh-renderer/index";
import useDocumentVisible from "@/hooks/useDocumentVisible";
import nodeRuntime from "@shared/node-runtime/renderer";
import BoundedLruCache, { estimateStringBytes } from "@renderer/utils/bounded-lru-cache";
import abortableArtwork from "./abortable-artwork";
import { BACKGROUND_FPS, backgroundRenderScale } from "./background-budget";
import { usePlayerState } from "@renderer/core/track-player/hooks";
import { PlayerState } from "@/common/constant";

const artworkCache = new BoundedLruCache<string>(8, 8 * 1024 * 1024);

async function resolveArtwork(artwork: string) {
    if (!/^https?:\/\//i.test(artwork)) {
        return artwork;
    }
    const cached = artworkCache.get(artwork);
    if (cached) {
        return cached;
    }
    const { dataBase64, mimeType } = await nodeRuntime.fetchCoverImage(artwork, "compatible-jpeg");
    const result = `data:${mimeType};base64,${dataBase64}`;
    artworkCache.set(artwork, result, estimateStringBytes(artwork) + estimateStringBytes(result));
    return result;
}

function loadArtwork(source: string, signal: AbortSignal) {
    return new Promise<HTMLImageElement>((resolve, reject) => {
        const image = new Image();
        const cleanup = () => {
            image.onload = null;
            image.onerror = null;
            signal.removeEventListener("abort", abort);
        };
        const abort = () => {
            cleanup();
            image.src = "";
            reject(new DOMException("Artwork retired", "AbortError"));
        };
        image.decoding = "async";
        if (/^https?:\/\//i.test(source)) {
            image.crossOrigin = "anonymous";
            image.referrerPolicy = "no-referrer";
        }
        image.onload = () => {
            cleanup(); resolve(image); 
        };
        image.onerror = () => {
            cleanup(); image.src = ""; reject(new Error("Failed to decode mesh artwork")); 
        };
        signal.addEventListener("abort", abort, { once: true });
        if (signal.aborted) {
            abort();
        } else {
            image.src = source;
        }
    });
}

interface IRendererSession {
    renderer: MeshGradientRenderer;
    pending: Promise<void>;
    retired: boolean;
}

/** Keep GPU resources only while this retained page is actually visible. */
export default function ClassicAmlLBackground({ active, artwork }: { active: boolean; artwork: string }) {
    const visible = useDocumentVisible();
    const live = active && visible;
    const playing = usePlayerState() === PlayerState.Playing;
    const playingRef = useRef(playing);
    playingRef.current = playing;
    const hostRef = useRef<HTMLDivElement>(null);
    const sessionRef = useRef<IRendererSession | null>(null);
    const [ready, setReady] = useState(false);

    useEffect(() => {
        const host = hostRef.current;
        setReady(false);
        if (!live || !host) {
            return;
        }
        const canvas = document.createElement("canvas");
        canvas.style.pointerEvents = "none";
        canvas.style.zIndex = "1";
        canvas.style.contain = "strict";
        let renderer: MeshGradientRenderer;
        try {
            renderer = new MeshGradientRenderer(canvas);
        } catch {
            canvas.getContext("webgl")?.getExtension("WEBGL_lose_context")?.loseContext();
            canvas.width = canvas.height = 0;
            return;
        }
        renderer.setFPS(BACKGROUND_FPS);
        renderer.setFlowSpeed(1);
        renderer.setHasLyric(true);
        host.append(canvas);
        const resize = () => renderer.setRenderScale(backgroundRenderScale(
            host.clientWidth, host.clientHeight, window.devicePixelRatio,
        ));
        const observer = new ResizeObserver(resize);
        observer.observe(host);
        window.addEventListener("resize", resize);
        resize();
        const session: IRendererSession = { renderer, pending: Promise.resolve(), retired: false };
        sessionRef.current = session;
        const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
        const syncMotion = () => renderer.setStaticMode(reducedMotion.matches || !playingRef.current);
        syncMotion();
        reducedMotion.addEventListener("change", syncMotion);
        return () => {
            session.retired = true;
            sessionRef.current = null;
            renderer.pause();
            observer.disconnect();
            window.removeEventListener("resize", resize);
            reducedMotion.removeEventListener("change", syncMotion);
            canvas.remove();
            canvas.width = canvas.height = 0;
            // setAlbum awaits bitmap decoding internally. Retire it before deleting
            // GL objects, otherwise its continuation can allocate after dispose.
            void session.pending.finally(() => {
                renderer.dispose();
                canvas.getContext("webgl")?.getExtension("WEBGL_lose_context")?.loseContext();
            });
        };
    }, [live]);

    useEffect(() => {
        sessionRef.current?.renderer.setStaticMode(
            !playing || window.matchMedia("(prefers-reduced-motion: reduce)").matches,
        );
    }, [live, playing]);

    useEffect(() => {
        const session = sessionRef.current;
        if (!live || !session) {
            return;
        }
        const controller = new AbortController();
        // Serialize uploads: repeated track changes cannot retain a backlog of
        // decoded covers or overlap async setAlbum calls on the same renderer.
        session.pending = session.pending.then(async () => {
            if (controller.signal.aborted || session.retired) {
                return;
            }
            const source = await abortableArtwork(resolveArtwork(artwork).catch(() => artwork), controller.signal);
            if (controller.signal.aborted || session.retired) {
                return;
            }
            const image = await loadArtwork(source, controller.signal);
            try {
                if (controller.signal.aborted || session.retired) {
                    return;
                }
                await session.renderer.setAlbum(image);
                if (!controller.signal.aborted && !session.retired) {
                    setReady(true);
                }
            } finally {
                image.src = "";
                if (session.retired) {
                    session.renderer.pause();
                }
            }
        }).catch(() => undefined);
        return () => controller.abort();
    }, [artwork, live]);

    return <div ref={hostRef} className="classic-amll-background" data-active={live}
        data-renderer-ready={ready ? "true" : "false"} aria-hidden="true" />;
}
