import { getPluginUpdateOptions } from "./import-format";

/** Update one package at a time so registry writes cannot race each other. */
export async function updateSelectedPlugins(
    plugins: IPlugin.Manifest[],
    install: (url: string, options: IPlugin.ImportOptions) => Promise<unknown>,
) {
    const result = { succeeded: 0, skipped: 0, failures: [] as { plugin: string; error: string }[] };
    const seen = new Set<string>();
    for (const plugin of plugins) {
        if (seen.has(plugin.id)) continue;
        seen.add(plugin.id);
        const url = plugin.srcUrl?.trim();
        if (!url) {
            result.skipped += 1;
            continue;
        }
        try {
            await install(url, getPluginUpdateOptions(plugin));
            result.succeeded += 1;
        } catch (error) {
            result.failures.push({ plugin: plugin.name, error: error instanceof Error ? error.message : String(error) });
        }
    }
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
