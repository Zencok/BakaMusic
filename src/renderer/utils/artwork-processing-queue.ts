// These limits bound concurrent decodes and queued source strings, not native RSS.
const MAX_ACTIVE_ARTWORK_JOBS = 2;
const MAX_WAITING_ARTWORK_JOBS = 16;
const MAX_WAITING_ARTWORK_BYTES = 8 * 1024 * 1024;
const waiting = new Set<() => void>();
let active = 0;
let waitingBytes = 0;

interface IArtworkJobOptions<T> {
    retainedBytes: number;
    fallback: () => T;
    signal?: AbortSignal;
}

export default function processArtwork<T>(
    task: () => Promise<T>,
    { retainedBytes, fallback, signal }: IArtworkJobOptions<T>,
): Promise<T> {
    if (signal?.aborted || (active >= MAX_ACTIVE_ARTWORK_JOBS && (
        waiting.size >= MAX_WAITING_ARTWORK_JOBS
        || !Number.isFinite(retainedBytes)
        || retainedBytes < 0
        || retainedBytes > MAX_WAITING_ARTWORK_BYTES - waitingBytes
    ))) {
        return Promise.resolve(fallback());
    }
    return new Promise((resolve, reject) => {
        const dequeue = () => {
            if (waiting.delete(run)) {
                waitingBytes -= retainedBytes;
            }
            signal?.removeEventListener("abort", cancel);
        };
        const cancel = () => {
            dequeue();
            resolve(fallback());
        };
        const run = () => {
            dequeue();
            if (signal?.aborted) {
                resolve(fallback());
                return;
            }
            active++;
            void Promise.resolve().then(task).then(resolve, reject).finally(() => {
                active--;
                waiting.values().next().value?.();
            });
        };
        if (active < MAX_ACTIVE_ARTWORK_JOBS) {
            run();
        } else {
            waiting.add(run);
            waitingBytes += retainedBytes;
            signal?.addEventListener("abort", cancel, { once: true });
        }
    });
}

export function releaseArtworkImage(image: HTMLImageElement) {
    image.onload = null;
    image.onerror = null;
    image.src = "";
}

export function loadArtworkImage(src: string, signal?: AbortSignal) {
    return new Promise<HTMLImageElement>((resolve, reject) => {
        const image = new Image();
        const fail = () => {
            signal?.removeEventListener("abort", fail);
            releaseArtworkImage(image);
            reject(new Error("Artwork load failed or cancelled"));
        };
        if (signal?.aborted) {
            fail();
            return;
        }
        image.decoding = "async";
        if (/^https?:\/\//i.test(src)) {
            image.crossOrigin = "anonymous";
            image.referrerPolicy = "no-referrer";
        }
        image.onload = () => {
            signal?.removeEventListener("abort", fail);
            image.onload = null;
            image.onerror = null;
            resolve(image);
        };
        image.onerror = fail;
        signal?.addEventListener("abort", fail, { once: true });
        image.src = src;
    });
}
