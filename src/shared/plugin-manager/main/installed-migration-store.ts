import fs from "fs/promises";
import path from "path";
import { randomUUID } from "crypto";

export interface InstalledMigrationRecord {
    id: string;
    targetId: string;
    sourceId: string;
    sourceHash: string;
    targetHash: string;
}
const validId = (value: unknown): value is string => typeof value === "string" && /^[a-z0-9][a-z0-9._-]{0,127}$/.test(value);
const validHash = (value: unknown) => typeof value === "string" && /^[a-f0-9]{64}$/.test(value);

/** Durable package pins; the library transaction and plugin files stay separate. */
export class InstalledMigrationStore {
    private records = new Map<string, InstalledMigrationRecord>();
    constructor(private readonly userDataPath: string) {}
    private get journalPath() {
        return path.join(this.userDataPath, "installed-plugin-migrations.json");
    }
    async setup() {
        try {
            const stat = await fs.lstat(this.journalPath);
            if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 1024 * 1024) throw new Error("Invalid installed migration journal");
            const text = await fs.readFile(this.journalPath, "utf8");
            if (Buffer.byteLength(text) > 1024 * 1024) throw new Error("Invalid installed migration journal");
            const value = JSON.parse(text);
            if (value?.version !== 1 || !Array.isArray(value.records) || value.records.length > 1000) throw new Error("Invalid installed migration journal");
            const records = new Map<string, InstalledMigrationRecord>();
            for (const record of value.records) {
                if (!validId(record?.id) || !validId(record.targetId) || record.id === record.targetId
                    || typeof record.sourceId !== "string" || !record.sourceId || record.sourceId.length > 512
                    || !validHash(record.sourceHash) || !validHash(record.targetHash) || records.has(record.id)) {
                    throw new Error("Invalid installed migration journal entry");
                }
                // Older local pins included settings hashes. Settings do not
                // participate in a data ownership move and may change on retry.
                records.set(record.id, { id: record.id, targetId: record.targetId, sourceId: record.sourceId,
                    sourceHash: record.sourceHash, targetHash: record.targetHash });
            }
            this.records = records;
        } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
    }
    get(id: string) {
        return this.records.get(id);
    }
    touches(id: string) {
        return [...this.records.values()].some((record) => record.id === id || record.targetId === id);
    }
    get size() {
        return this.records.size;
    }
    get pendingTargets() {
        return [...this.records.values()].map(({ id, targetId }) => ({ id, targetId }));
    }
    async save(record: InstalledMigrationRecord) {
        const next = new Map(this.records); next.set(record.id, { ...record });
        await this.persist(next);
    }
    async complete(id: string) {
        const next = new Map(this.records); next.delete(id);
        await this.persist(next);
    }
    private async persist(records: Map<string, InstalledMigrationRecord>) {
        if (records.size > 1000) throw new Error("Installed migration journal exceeds the limit");
        const body = JSON.stringify({ version: 1, records: [...records.values()] });
        if (Buffer.byteLength(body) > 1024 * 1024) throw new Error("Installed migration journal exceeds the limit");
        const temporary = `${this.journalPath}.${randomUUID()}.tmp`;
        try {
            const handle = await fs.open(temporary, "wx");
            try {
                await handle.writeFile(body, "utf8"); await handle.sync();
            } finally {
                await handle.close();
            }
            await fs.rename(temporary, this.journalPath);
            this.records = records;
        } finally {
            await fs.rm(temporary, { force: true }).catch(() => undefined);
        }
    }
}
