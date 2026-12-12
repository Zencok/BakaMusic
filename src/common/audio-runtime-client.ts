import { spawn, type ChildProcessWithoutNullStreams } from "child_process";
import path from "path";

/** Control frames only. Decoded audio never crosses the JSON transport. */
export class AudioRuntimeClient {
    private child: ChildProcessWithoutNullStreams | null = null;
    private sequence = 0;
    private pending = new Map<string, {
        resolve(value: unknown): void;
        reject(error: Error): void;
        timer: ReturnType<typeof setTimeout>;
    }>();

    constructor(private readonly executable: string, private readonly limits = {
        requestBytes: 128 * 1024,
        responseBytes: 1024 * 1024,
    }, private readonly onFailure?: (error: Error) => void) {
        for (const limit of Object.values(limits)) {
            if (!Number.isSafeInteger(limit) || limit < 1024 || limit > 12 * 1024 * 1024) {
                throw new Error("Invalid runtime transport limit");
            }
        }
    }

    private start() {
        if (this.child && this.child.exitCode === null && !this.child.killed) return this.child;
        const environment: NodeJS.ProcessEnv = {};
        for (const key of ["SystemRoot", "WINDIR", "TEMP", "TMP", "TMPDIR", "LANG", "LC_ALL", "TZ", "SSL_CERT_DIR", "SSL_CERT_FILE"]) {
            if (process.env[key] !== undefined) environment[key] = process.env[key];
        }
        const child = spawn(this.executable, [], {
            shell: false, windowsHide: true, env: environment, stdio: ["pipe", "pipe", "pipe"],
        });
        this.child = child;
        let buffer = "";
        child.stdout.setEncoding("utf8");
        child.stdout.on("data", (chunk: string) => {
            if (this.child !== child) return;
            buffer += chunk;
            if (Buffer.byteLength(buffer) > this.limits.responseBytes) {
                this.fail(child, new Error("Audio decoder control response is too large"));
                return;
            }
            let newline: number;
            while ((newline = buffer.indexOf("\n")) >= 0) {
                const line = buffer.slice(0, newline);
                buffer = buffer.slice(newline + 1);
                if (!line.trim()) continue;
                try {
                    const value = JSON.parse(line);
                    if (value.jsonrpc !== "2.0" || typeof value.id !== "string") throw new Error("Invalid audio decoder control response");
                    const request = this.pending.get(value.id);
                    if (!request) continue;
                    this.pending.delete(value.id);
                    clearTimeout(request.timer);
                    if (value.error) request.reject(new Error(String(value.error.message).slice(0, 4096)));
                    else request.resolve(value.result);
                } catch (error) {
                    this.fail(child, error instanceof Error ? error : new Error(String(error)));
                    return;
                }
            }
        });
        // Drain diagnostics so a full stderr pipe cannot stop decoding.
        child.stderr.resume();
        child.stdin.on("error", (error) => this.fail(child, error));
        child.on("error", (error) => this.fail(child, error));
        child.on("exit", (code, signal) => this.fail(child, new Error(`Audio decoder exited (${code ?? signal})`)));
        return child;
    }

    call<T>(method: "encrypted_media.register" | "encrypted_media.close" | "metadata.read" | "metadata.write" | "audio.open" | "audio.close" | "audio.probe" | "audio.transcode" | "video.open" | "video.close" | "video.probe" | "video.control", params: object, timeoutMs = 30_000, signal?: AbortSignal): Promise<T> {
        if (signal?.aborted) return Promise.reject(new Error("Audio decoder request cancelled"));
        if (this.pending.size >= 16) return Promise.reject(new Error("Audio decoder request limit reached"));
        const child = this.start();
        const id = `audio-${++this.sequence}`;
        const frame = JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n";
        if (Buffer.byteLength(frame) > this.limits.requestBytes) return Promise.reject(new Error("Audio decoder request is too large"));
        return new Promise<T>((resolve, reject) => {
            const timer = setTimeout(() => this.fail(child, new Error(`Audio decoder timed out: ${method}`)), timeoutMs);
            const abort = () => {
                if (!this.pending.has(id)) return;
                signal?.removeEventListener("abort", abort);
                reject(new Error("Audio decoder request cancelled"));
                if (this.child === child) child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: `audio-${++this.sequence}`,
                    method: "cancel", params: { requestId: id } }) + "\n", (error) => {
                    if (error) this.fail(child, error);
                });
            };
            this.pending.set(id, {
                resolve: (value) => {
                    signal?.removeEventListener("abort", abort);
                    if (signal?.aborted && (method === "audio.open" || method === "video.open")) {
                        const token = (value as { token?: unknown } | null)?.token;
                        if (typeof token === "string") void this.call(method === "audio.open" ? "audio.close" : "video.close", { token }).catch(() => undefined);
                    }
                    resolve(value as T);
                },
                reject: (error) => {
                    signal?.removeEventListener("abort", abort); reject(error);
                },
                timer,
            });
            signal?.addEventListener("abort", abort, { once: true });
            child.stdin.write(frame, (error) => {
                if (error) this.fail(child, error);
            });
        });
    }

    private fail(child: ChildProcessWithoutNullStreams, error: Error) {
        if (this.child !== child) return;
        this.child = null;
        for (const request of this.pending.values()) {
            clearTimeout(request.timer);
            request.reject(error);
        }
        this.pending.clear();
        child.kill();
        this.onFailure?.(error);
    }

    dispose() {
        if (this.child) this.fail(this.child, new Error("Audio decoder disposed"));
    }
}

export function audioRuntimePath(resources: string) {
    return path.join(resources, ".service", "plugin-v2", `${process.platform}-${process.arch}`,
        process.platform === "win32" ? "baka-plugin-runtime.exe" : "baka-plugin-runtime");
}
