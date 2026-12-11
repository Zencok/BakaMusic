// Decoded artwork and source-sized canvases live outside the JS heap. Cache
// entry/byte limits alone cannot bound these while many promises are pending.
const MAX_ACTIVE_ARTWORK_JOBS = 2;
const MAX_WAITING_ARTWORK_JOBS = 16;
const MAX_WAITING_ARTWORK_BYTES = 8 * 1024 * 1024;
const waiting = new Set<() => void>();
let active = 0;
let waitingBytes = 0;

interface IArtworkJobOptions<T> {
    retainedBytes: number;
    fallback: () => T;
}

export default function processArtwork<T>(
    task: () => Promise<T>,
    { retainedBytes, fallback }: IArtworkJobOptions<T>,
): Promise<T> {
    // Under pressure keep the original image usable instead of retaining an
    // unbounded set of source strings in queued closures after LRU eviction.
    if (active >= MAX_ACTIVE_ARTWORK_JOBS && (
        waiting.size >= MAX_WAITING_ARTWORK_JOBS
        || !Number.isFinite(retainedBytes)
        || retainedBytes < 0
        || retainedBytes > MAX_WAITING_ARTWORK_BYTES - waitingBytes
    )) {
        return Promise.resolve(fallback());
    }
    return new Promise((resolve, reject) => {
        const run = () => {
            if (waiting.delete(run)) {
                waitingBytes -= retainedBytes;
            }
            active++;
            void Promise.resolve().then(task).then(resolve, reject).finally(() => {
                active--;
                const next = waiting.values().next().value;
                if (next) {
                    next();
                }
            });
        };
        if (active < MAX_ACTIVE_ARTWORK_JOBS) {
            run();
        } else {
            waiting.add(run);
            waitingBytes += retainedBytes;
        }
    });
}
