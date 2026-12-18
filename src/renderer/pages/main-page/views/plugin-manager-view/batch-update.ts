import { mapWithConcurrency } from "@/common/concurrency-util";
import { getPluginUpdateOptions } from "./import-format";

// Overlap downloads while the main process serializes registry mutations.
const UPDATE_CONCURRENCY = 6;

export async function updateSelectedPlugins(
    plugins: IPlugin.Manifest[],
    install: (url: string, options: IPlugin.ImportOptions) => Promise<unknown>,
) {
    const result = { succeeded: 0, skipped: 0, failures: [] as { plugin: string; error: string }[] };
    const seen = new Set<string>();
    const updates: { plugin: IPlugin.Manifest; url: string }[] = [];
    for (const plugin of plugins) {
        if (seen.has(plugin.id)) continue;
        seen.add(plugin.id);
        const url = plugin.srcUrl?.trim();
        if (!url) {
            result.skipped += 1;
            continue;
        }
        updates.push({ plugin, url });
    }
    const outcomes = await mapWithConcurrency(updates, UPDATE_CONCURRENCY, async ({ plugin, url }) => {
        try {
            await install(url, getPluginUpdateOptions(plugin));
            return null;
        } catch (error) {
            return { plugin: plugin.name, error: error instanceof Error ? error.message : String(error) };
        }
    });
    result.failures = outcomes.filter((failure) => failure !== null);
    result.succeeded = updates.length - result.failures.length;
    return result;
}

/** Only the supplied selection is removed; one failed package does not stop the rest. */
export async function uninstallSelectedPlugins(
    plugins: Pick<IPlugin.IPluginDelegate, "id" | "hash" | "name">[],
    uninstall: (hash: string) => Promise<unknown>,
) {
    const result = { succeeded: 0, failures: [] as { id: string; plugin: string; error: string }[] };
    const seen = new Set<string>();
    for (const plugin of plugins) {
        if (seen.has(plugin.id)) continue;
        seen.add(plugin.id);
        try {
            await uninstall(plugin.hash);
            result.succeeded += 1;
        } catch (error) {
            result.failures.push({ id: plugin.id, plugin: plugin.name, error: error instanceof Error ? error.message : String(error) });
        }
    }
    return result;
}
