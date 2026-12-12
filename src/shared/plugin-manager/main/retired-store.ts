import fs from "fs/promises";
import path from "path";
import { createHash, randomUUID } from "crypto";
import { localPluginHash, localPluginName } from "@/common/constant";

const MAX_JOURNAL_BYTES = 4 * 1024 * 1024;
export const RETIRED_DIRECTORIES = ["bakamusic-plugins", "musicfree-plugins"];
export const retiredDigest = (source: string) => createHash("sha256").update(source, "utf8").digest("hex");
export interface RetiredMigrationRecord {
    id: string;
    path: string;
    platform: string;
    sourceHash: string;
    sidecarHash?: string;
    targetId: string;
    targetName: string;
    targetSourceId?: string;
    name: string;
    version?: string;
    author?: string;
    phase: "pinned" | "cleanup" | "complete";
    dataMigrationCompleted?: boolean;
    historicalAliases?: string[];
}
function missing(error: unknown) {
    return (error as NodeJS.ErrnoException)?.code === "ENOENT";
}

/** Main-owned pins survive renderer failures and the script/sidecar deletion window. */
export class RetiredMigrationStore {
    private records = new Map<string, RetiredMigrationRecord>();
    constructor(private readonly userDataPath: string) {}
    private get journalPath() {
        return path.join(this.userDataPath, "retired-plugin-migrations.json");
    }
    async setup() {
        try {
            const stat = await fs.lstat(this.journalPath);
            if (!stat.isFile() || stat.isSymbolicLink() || stat.size > MAX_JOURNAL_BYTES) throw new Error("Invalid retired migration journal");
            const source = await fs.readFile(this.journalPath, "utf8");
            if (Buffer.byteLength(source) > MAX_JOURNAL_BYTES) throw new Error("Retired migration journal exceeds the limit");
            const value = JSON.parse(source);
            if (value?.version !== 1 || !Array.isArray(value.records) || value.records.length > 2000) throw new Error("Invalid retired migration journal");
            const records = new Map<string, RetiredMigrationRecord>();
            for (const record of value.records) {
                if (!record || typeof record.id !== "string" || !/^[a-f0-9]{64}$/.test(record.id)
                    || typeof record.sourceHash !== "string" || !/^[a-f0-9]{64}$/.test(record.sourceHash)
                    || record.sidecarHash !== undefined && !/^[a-f0-9]{64}$/.test(record.sidecarHash)
                    || typeof record.path !== "string" || record.path.length > 32768 || record.id !== retiredDigest(record.path)
                    || ![".js", ".mjs"].includes(path.extname(record.path).toLowerCase())
                    || typeof record.platform !== "string" || !record.platform || record.platform.length > 128
                    || typeof record.targetId !== "string" || !/^[a-z0-9][a-z0-9._-]{0,127}$/.test(record.targetId)
                    || typeof record.name !== "string" || record.name.length > 512
                    || typeof record.targetName !== "string" || record.targetName.length > 512
                    || [record.version, record.author].some((field) => field !== undefined && (typeof field !== "string" || field.length > 512))
                    || record.targetSourceId !== undefined && (typeof record.targetSourceId !== "string" || record.targetSourceId.length > 512)
                    || record.dataMigrationCompleted !== undefined && typeof record.dataMigrationCompleted !== "boolean"
                    || record.historicalAliases !== undefined && (!Array.isArray(record.historicalAliases)
                        || record.historicalAliases.length > 50 || new Set(record.historicalAliases).size !== record.historicalAliases.length
                        || record.historicalAliases.some((alias: unknown) => typeof alias !== "string" || !alias || alias.length > 128
                            || [...alias].some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127)
                            || ["__proto__", "prototype", "constructor", localPluginHash, localPluginName].includes(alias)))
                    || !["pinned", "cleanup", "complete"].includes(record.phase) || records.has(record.id)) throw new Error("Invalid retired migration journal entry");
                this.assertKnownPath(record.path, RETIRED_DIRECTORIES);
                records.set(record.id, record);
            }
            this.records = records;
        } catch (error) {
            // An unreadable/corrupt existing pin must not silently permit another target.
            if (!missing(error)) throw error;
        }
    }
    get(id: string) {
        const value = this.records.get(id); return value ? { ...value } : undefined;
    }
    pending() {
        return [...this.records.values()].filter((record) => record.phase !== "complete").map((record) => ({ ...record }));
    }
    all() {
        return [...this.records.values()].map((record) => ({ ...record }));
    }
    async sourceExists(record: RetiredMigrationRecord) {
        this.assertKnownPath(record.path, RETIRED_DIRECTORIES);
        try {
            await fs.lstat(record.path);
            return true;
        } catch (error) {
            if (missing(error)) return false;
            throw error;
        }
    }
    async save(record: RetiredMigrationRecord) {
        const next = new Map(this.records); next.set(record.id, { ...record });
        if (next.size > 2000) throw new Error("Retired migration journal entry limit reached");
        const body = JSON.stringify({ version: 1, records: [...next.values()] });
        if (Buffer.byteLength(body) > MAX_JOURNAL_BYTES) throw new Error("Retired migration journal exceeds the limit");
        const temporary = `${this.journalPath}.${randomUUID()}.tmp`;
        try {
            const handle = await fs.open(temporary, "wx");
            try {
                await handle.writeFile(body, "utf8"); await handle.sync();
            } finally {
                await handle.close();
            }
            await fs.rename(temporary, this.journalPath);
            this.records = next;
        } finally {
            await fs.rm(temporary, { force: true }).catch(() => undefined);
        }
    }
    private assertKnownPath(filePath: string, directories: string[]) {
        const resolved = path.resolve(filePath);
        if (resolved !== filePath || !directories.some((name) => path.dirname(resolved) === path.resolve(this.userDataPath, name))) {
            throw new Error("Retired plugin path is outside its original directory");
        }
    }
    async validatePath(filePath: string, directories = RETIRED_DIRECTORIES, allowMissing = false) {
        this.assertKnownPath(filePath, directories);
        const directory = path.dirname(filePath);
        const directoryStat = await fs.lstat(directory);
        const root = await fs.realpath(this.userDataPath);
        const expectedDirectory = path.join(root, path.basename(directory));
        if (!directoryStat.isDirectory() || directoryStat.isSymbolicLink() || await fs.realpath(directory) !== expectedDirectory) {
            throw new Error("Retired plugin directory changed or is a symbolic link");
        }
        try {
            const stat = await fs.lstat(filePath);
            if (!stat.isFile() || stat.isSymbolicLink() || await fs.realpath(filePath) !== path.join(expectedDirectory, path.basename(filePath))) {
                throw new Error("Retired plugin file changed or is a symbolic link");
            }
            return stat;
        } catch (error) {
            if (allowMissing && missing(error)) return undefined; throw error;
        }
    }
    async readSource(filePath: string, allowMissing = false, maxBytes = 32 * 1024 * 1024) {
        const stat = await this.validatePath(filePath, RETIRED_DIRECTORIES, allowMissing);
        if (!stat) return undefined;
        if (stat.size > maxBytes) throw new Error("Retired plugin source exceeds the accepted size");
        const source = await fs.readFile(filePath, "utf8");
        if (Buffer.byteLength(source) > maxBytes) throw new Error("Retired plugin source exceeds the accepted size");
        return source;
    }
    async sidecarHash(filePath: string) {
        const source = await this.readSource(`${filePath}.integrity.json`, true, 1024 * 1024);
        return source === undefined ? undefined : retiredDigest(source);
    }
    async verify(record: RetiredMigrationRecord) {
        const allowMissing = record.phase === "cleanup";
        const source = await this.readSource(record.path, allowMissing);
        if (source !== undefined && retiredDigest(source) !== record.sourceHash) throw new Error("Retired plugin source changed after migration was selected");
        const sidecarHash = await this.sidecarHash(record.path);
        if (sidecarHash !== record.sidecarHash && !(allowMissing && sidecarHash === undefined)) throw new Error("Retired plugin integrity record changed after migration was selected");
    }
    async removeFiles(filePath: string, directories = RETIRED_DIRECTORIES) {
        // Validate both exact paths before either deletion; never recurse or follow links.
        await this.validatePath(filePath, directories, true);
        await this.validatePath(`${filePath}.integrity.json`, directories, true);
        await fs.rm(filePath, { force: true });
        await fs.rm(`${filePath}.integrity.json`, { force: true });
    }
}
