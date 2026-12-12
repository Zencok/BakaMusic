import path from "path";
import { existsSync } from "fs";
import { AudioRuntimeClient, audioRuntimePath } from "./audio-runtime-client";

export interface ITaglibPicture {
    format: string;
    data: Buffer;
    description?: string;
    pictureType?: string;
}

export interface ITaglibReadOptions {
    /** When false, skip audio property probing (duration/bitrate/...). Default true. */
    duration?: boolean;
    /** When true, skip embedded cover extraction. Default false. */
    skipCovers?: boolean;
    /** Scan artwork needs only the first embedded image. */
    firstCoverOnly?: boolean;
}

export interface ITaglibReadResult {
    title?: string;
    artist?: string;
    album?: string;
    albumArtist?: string;
    lyrics?: string;
    duration?: number;
    bitrate?: number;
    sampleRate?: number;
    bitsPerSample?: number;
    channels?: number;
    lossless?: boolean;
    codec?: string;
    container?: string;
    pictures?: ITaglibPicture[];
}

export interface ITaglibWritePicture {
    path?: string;
    data?: Buffer;
    mimeType?: string;
}

export interface ITaglibWriteInput {
    title?: string;
    artist?: string;
    album?: string;
    albumArtist?: string;
    lyrics?: string | null;
    pictures?: ITaglibWritePicture[];
    clearPictures?: boolean;
}

let client: AudioRuntimeClient | undefined;
let idleTimer: ReturnType<typeof setTimeout> | undefined;
let activeRequests = 0;
let clientPath: string | undefined;
export function resolveMetadataRuntimePath(): string {
    if (process.env.BAKA_AUDIO_RUNTIME_PATH) return process.env.BAKA_AUDIO_RUNTIME_PATH;
    const roots = [
        ...(typeof process.resourcesPath === "string" && process.resourcesPath ? [path.join(process.resourcesPath, "res")] : []),
        path.resolve(__dirname, "../../res"),
        path.resolve(process.cwd(), "res"),
    ];
    for (const root of roots) {
        const executable = audioRuntimePath(root);
        if (existsSync(executable)) return executable;
    }
    throw new Error("Rust metadata runtime executable is missing");
}
async function request<T>(method: "metadata.read" | "metadata.write", params: object, timeout = 60_000): Promise<T> {
    const executable = resolveMetadataRuntimePath();
    if (idleTimer) clearTimeout(idleTimer);
    idleTimer = undefined;
    if (clientPath !== executable && activeRequests === 0) {
        client?.dispose();
        client = undefined;
    }
    client ??= new AudioRuntimeClient(executable, { requestBytes: 12 * 1024 * 1024, responseBytes: 12 * 1024 * 1024 });
    clientPath = executable;
    activeRequests++;
    try {
        return await client.call<T>(method, params, timeout);
    } finally {
        activeRequests--;
        if (activeRequests === 0) {
            idleTimer = setTimeout(() => {
                client?.dispose();
                client = undefined;
                idleTimer = undefined;
            }, 10_000);
            idleTimer.unref();
        }
    }
}

export async function readTags(filePath: string, options?: ITaglibReadOptions): Promise<ITaglibReadResult> {
    const result = await request<Omit<ITaglibReadResult, "pictures"> & {
        pictures?: (Omit<ITaglibPicture, "data"> & { dataBase64: string })[];
    }>("metadata.read", { path: filePath, options });
    return { ...result, pictures: result.pictures?.map((picture) => ({
        ...picture, data: Buffer.from(picture.dataBase64, "base64"),
    })) };
}

export async function writeTags(filePath: string, tags: ITaglibWriteInput): Promise<void> {
    let coverBytes = 0;
    for (const picture of tags.pictures ?? []) coverBytes += picture.data?.length ?? 0;
    if (coverBytes > 8 * 1024 * 1024) throw new Error("Cover images exceed 8 MiB limit");
    await request("metadata.write", { path: filePath, tags: {
        ...tags,
        pictures: tags.pictures?.map(({ data, ...picture }) => ({
            ...picture, ...(data ? { dataBase64: data.toString("base64") } : {}),
        })),
    } }, 600_000);
}
