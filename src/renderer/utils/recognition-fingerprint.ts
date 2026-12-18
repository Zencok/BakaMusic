// The third-party WASM runtime lives only for one offline fingerprint.
export function fingerprint(pcm: Uint8Array): Promise<string> {
    const url = new URL("../../../res/recognition/fingerprint.worklet.js", import.meta.url);
    return new Promise((resolve, reject) => {
        const worker = new Worker(url);
        const timer = window.setTimeout(() => finish(null), 10000);
        function finish(value: unknown) {
            window.clearTimeout(timer);
            worker.terminate();
            if (typeof value === "string" && /^[A-Za-z0-9+/]+={0,2}$/.test(value) && value.length <= 8192) {
                resolve(value);
            } else reject(new Error("Fingerprint generation failed"));
        }
        worker.onmessage = event => finish(event.data);
        worker.onerror = () => finish(null);
        worker.postMessage(pcm.buffer, [pcm.buffer]);
    });
}
