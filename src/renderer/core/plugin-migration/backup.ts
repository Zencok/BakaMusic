import Dexie, { type Table } from "dexie";
import type { PluginAliases } from "./model";

interface MigrationBackup {
    key: string;
    createdAt: number;
    aliases: PluginAliases;
    stage: string;
    before: unknown;
}

class PluginMigrationDB extends Dexie {
    backups!: Table<MigrationBackup, string>;
    completed!: Table<{ key: string; completedAt: number }, string>;

    constructor() {
        super("pluginMigrationDB");
        this.version(1).stores({ backups: "&key, createdAt" });
        this.version(2).stores({ backups: "&key, createdAt", completed: "&key" });
    }
}

export const pluginMigrationDB = new PluginMigrationDB();

export function createMigrationBackup(aliases: PluginAliases) {
    const mapping = JSON.stringify(Object.entries(aliases).sort(([a], [b]) => a.localeCompare(b)));
    return async (stage: string, before: unknown) => Dexie.ignoreTransaction(async () => {
        const key = JSON.stringify([mapping, stage]);
        return pluginMigrationDB.transaction("rw", pluginMigrationDB.backups, async () => {
            const existing = await pluginMigrationDB.backups.get(key);
            if (existing) {
                return existing.before;
            }
            await pluginMigrationDB.backups.add({ key, createdAt: Date.now(), aliases, stage, before });
            return before;
        });
    });
}
