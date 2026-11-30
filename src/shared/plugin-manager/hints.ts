/** Manifest hint keys describe UI actions, independently of V2 capabilities. */
export function normalizeHintLines(value: unknown): string[] {
    const values = typeof value === "string" ? [value] : Array.isArray(value) ? value : [];
    return [...new Set(values.filter((hint): hint is string => typeof hint === "string")
        .map((hint) => hint.trim()).filter(Boolean))];
}

export function normalizePluginHints(value: unknown): Record<string, string[]> {
    if (!value || typeof value !== "object" || Array.isArray(value)) return {};
    return Object.fromEntries(Object.entries(value).map(([key, hints]) => [key, normalizeHintLines(hints)]));
}

export function getPluginHints(plugin: Pick<IPlugin.Manifest, "hints">, method: string): string[] {
    return normalizePluginHints(plugin.hints)[method] ?? [];
}
