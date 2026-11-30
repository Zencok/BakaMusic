import PluginManager from "@shared/plugin-manager/renderer";
import { migratePluginData } from "./index";

type MigrationProvider = Pick<IPlugin.IPluginDelegate, "id" | "kind" | "sourceId">;

/** sourceId is the identity protocol; names and resolver sources never prove compatibility. */
export function isInstalledMigrationTarget(
    source: MigrationProvider | null | undefined,
    target: MigrationProvider | null | undefined,
    targetMeta?: IPlugin.IPluginMeta,
) {
    return !!source && !!target && source.kind === "provider" && target.kind === "provider"
        && typeof source.id === "string" && source.id.length > 0 && source.id !== target.id
        && typeof target.id === "string" && target.id.length > 0
        && targetMeta?.disabled !== true
        && typeof source.sourceId === "string" && source.sourceId.trim().length > 0
        && source.sourceId === target.sourceId;
}

let running = false;

/** Confirmation belongs to the caller. Main validates and pins both installations before writes. */
export async function migrateInstalledPluginData(
    source: MigrationProvider,
    target: MigrationProvider,
    targetMeta?: IPlugin.IPluginMeta,
): Promise<void> {
    if (!isInstalledMigrationTarget(source, target, targetMeta)) throw new Error("plugin_migration_invalid_target");
    if (running) throw new Error("plugin_migration_busy");
    running = true;
    try {
        const ticket = await PluginManager.beginInstalledMigration(source.id, target.id);
        // Never accept a stale or overbroad alias ticket for an explicit two-provider move.
        if (ticket.id !== source.id || ticket.targetId !== target.id
            || !ticket.aliases || Object.keys(ticket.aliases).length !== 1
            || ticket.aliases[source.id] !== target.id) {
            throw new Error("plugin_migration_invalid_aliases");
        }
        await migratePluginData(ticket.aliases);
        // Completion clears the retry pin; it leaves packages and their settings intact.
        await PluginManager.completeInstalledMigration(ticket.id, ticket.targetId);
    } finally {
        running = false;
    }
}
