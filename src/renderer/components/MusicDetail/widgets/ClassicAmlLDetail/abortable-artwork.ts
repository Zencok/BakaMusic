/** Retire a non-cancellable IPC wait without retaining its renderer session. */
export default function abortableArtwork<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
    return new Promise((resolve, reject) => {
        const abort = () => reject(new DOMException("Artwork retired", "AbortError"));
        if (signal.aborted) {
            abort();
        } else {
            signal.addEventListener("abort", abort, { once: true });
        }
        void work.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
    });
}
