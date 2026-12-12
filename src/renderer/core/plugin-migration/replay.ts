import { pluginMigrationDB } from "./backup";
import { PluginIdentityMapper, type PluginAliases } from "./model";

/** Completion belongs to this origin's IndexedDB, never the shared package journal. */
export async function replayCompletedPluginMigrations(
    tickets: IPlugin.RetiredMigration[],
    migrate: (aliases: PluginAliases) => Promise<void>,
) {
    for (const ticket of tickets) {
        const mapper = new PluginIdentityMapper(ticket.aliases);
        if (Object.values(mapper.aliases).some((target) => target !== ticket.targetId)) {
            throw new Error("plugin_migration_invalid_aliases");
        }
        const key = JSON.stringify(["canonical-v1", ticket.id, ticket.targetId,
            Object.entries(mapper.aliases).sort(([a], [b]) => a.localeCompare(b))]);
        if (await pluginMigrationDB.completed.get(key)) continue;
        await migrate(mapper.aliases);
        // A failed write or process exit retries the idempotent migration on next startup.
        await pluginMigrationDB.completed.put({ key, completedAt: Date.now() });
    }
}
