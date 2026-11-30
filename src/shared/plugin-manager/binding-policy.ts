/** Application policy shared with Flutter's public V2 provider binding UI. */
export function supportsPublicResolverBinding(plugin: {
    id: string;
    kind: string;
    sourceId?: string;
    capabilities: readonly string[];
}): boolean {
    return plugin.kind === "provider" && /^cc\.baka\.[a-z][a-z0-9-]*$/.test(plugin.id)
        && !!plugin.sourceId && plugin.capabilities.includes("media.prepare");
}
