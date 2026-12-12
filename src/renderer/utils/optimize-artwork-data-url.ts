import BoundedLruCache, { estimateStringBytes } from "@/common/cache/bounded-lru-cache";
import processArtwork, {
    loadArtworkImage,
    releaseArtworkImage,
} from "./artwork-processing-queue";

const MIN_ARTWORK_DATA_URL_LENGTH_TO_OPTIMIZE = 24 * 1024;
const MAX_LOCAL_ARTWORK_THUMBNAIL_SIZE = 160;
const MAX_OPTIMIZED_ARTWORK_CACHE_SIZE = 120;
const MAX_OPTIMIZED_ARTWORK_CACHE_BYTES = 16 * 1024 * 1024;

const optimizedArtworkCache = new BoundedLruCache<Promise<string> | string>(
    MAX_OPTIMIZED_ARTWORK_CACHE_SIZE,
    MAX_OPTIMIZED_ARTWORK_CACHE_BYTES,
);

function getArtworkCacheKey(src: string) {
    if (!src.startsWith("data:image/")) {
        return src;
    }
    return `${src.slice(0, 48)}:${src.length}:${src.slice(-48)}`;
}

function getCachedArtwork(cacheKey: string) {
    const cached = optimizedArtworkCache.get(cacheKey);
    if (!cached) {
        return null;
    }
    return cached;
}

function setCachedArtwork(
    cacheKey: string,
    value: Promise<string> | string,
    estimatedBytes: number,
) {
    optimizedArtworkCache.set(cacheKey, value, estimatedBytes);
}

export function shouldOptimizeArtworkDataUrl(src?: string | null): src is string {
    return !!src &&
        src.startsWith("data:image/") &&
        !src.startsWith("data:image/svg+xml") &&
        src.length > MIN_ARTWORK_DATA_URL_LENGTH_TO_OPTIMIZE;
}

export default async function optimizeArtworkDataUrl(
    src?: string | null,
    signal?: AbortSignal,
) {
    if (!shouldOptimizeArtworkDataUrl(src)) {
        return src;
    }

    const cacheKey = getArtworkCacheKey(src);
    const cached = getCachedArtwork(cacheKey);
    if (typeof cached === "string") {
        return cached;
    }
    if (cached && !signal) {
        return cached;
    }

    let failed = false;
    const task = processArtwork(async () => {
        let canvas: HTMLCanvasElement | null = null;
        let image: HTMLImageElement | null = null;
        try {
            image = await loadArtworkImage(src, signal);
            const width = image.naturalWidth;
            const height = image.naturalHeight;

            if (!width || !height) {
                image.src = "";
                return src;
            }

            const scale = Math.min(
                1,
                MAX_LOCAL_ARTWORK_THUMBNAIL_SIZE / Math.max(width, height),
            );
            const outputWidth = Math.max(1, Math.round(width * scale));
            const outputHeight = Math.max(1, Math.round(height * scale));

            canvas = document.createElement("canvas");
            canvas.width = outputWidth;
            canvas.height = outputHeight;

            const context = canvas.getContext("2d", {
                alpha: true,
            });

            if (!context) {
                image.src = "";
                return src;
            }

            context.imageSmoothingEnabled = true;
            context.imageSmoothingQuality = "high";
            context.clearRect(0, 0, outputWidth, outputHeight);
            context.drawImage(image, 0, 0, outputWidth, outputHeight);

            // Release decoded image bitmap
            image.src = "";

            const optimizedSrc = canvas.toDataURL("image/webp", 0.82);

            // Release canvas native memory
            canvas.width = 0;
            canvas.height = 0;
            canvas = null;

            if (!optimizedSrc || optimizedSrc.length >= src.length) {
                return src;
            }

            return optimizedSrc;
        } catch {
            failed = true;
            return src;
        } finally {
            if (image) {
                releaseArtworkImage(image);
            }
            if (canvas) {
                canvas.width = 0;
                canvas.height = 0;
            }
        }
    }, {
        retainedBytes: estimateStringBytes(src),
        signal,
        fallback: () => {
            failed = true;
            return src;
        },
    });

    if (!signal) {
        setCachedArtwork(
            cacheKey,
            task,
            Math.min(estimateStringBytes(src), MAX_OPTIMIZED_ARTWORK_CACHE_BYTES),
        );
    }
    const result = await task;
    // Failed/pressure fallbacks must remain retryable after resources are available.
    if (!signal && optimizedArtworkCache.get(cacheKey) === task) {
        optimizedArtworkCache.delete(cacheKey);
    }
    if (!failed && !signal?.aborted) {
        setCachedArtwork(cacheKey, result, estimateStringBytes(result));
    }
    return result;
}
