export interface PluginRoutingDelegate {
    id?: string | number;
    platform?: string;
    hash?: string;
    $pluginDelegateId?: string;
    $pluginDelegateHash?: string;
}

function nonemptyString(value: unknown): string | undefined {
    return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

/** Media IDs and plugin descriptor IDs occupy different identity namespaces. */
export function resolvePluginProviderId(delegate: PluginRoutingDelegate | null | undefined): string {
    return nonemptyString(delegate?.$pluginDelegateId)
        ?? nonemptyString(delegate?.$pluginDelegateHash)
        ?? nonemptyString(delegate?.platform)
        ?? nonemptyString(delegate?.hash)
        ?? nonemptyString(delegate?.id)
        ?? "";
}

function record(value: unknown): Record<string, unknown> | undefined {
    return value !== null && typeof value === "object" && !Array.isArray(value)
        ? value as Record<string, unknown>
        : undefined;
}

function stampEntity(value: unknown, providerId: string, kind?: string): unknown {
    const entity = record(value);
    if (!entity || !("id" in entity || "title" in entity || "name" in entity)) return value;
    const entityKind = nonemptyString(entity.kind) ?? kind;
    return {
        ...entity,
        ...(entityKind ? { kind: entityKind } : {}),
        platform: providerId,
        $pluginDelegateHash: providerId,
        $pluginDelegateId: providerId,
    };
}

/** Supply host ownership and missing semantic kinds, preserving media IDs and provider data. */
export function normalizePluginResult(
    capability: string,
    providerId: string,
    raw: unknown,
    request: Record<string, unknown> = {},
): unknown {
    const entityKind = nonemptyString(record(request.entity)?.kind);
    const requestedKind = nonemptyString(request.kind);
    const itemKind = capability === "search" || capability === "collections.members"
        ? requestedKind
        : capability === "discovery.playlists" ? "sheet"
            : capability === "discovery.charts" ? "chart"
                : capability === "recognition.identify" ? "music"
                    : undefined;
    if (Array.isArray(raw)) return raw.map((item) => stampEntity(item, providerId, itemKind));
    const result = record(raw);
    if (!result) return raw;
    if (capability === "entities.get" || capability === "collections.get" || capability === "links.resolve") {
        return stampEntity(result, providerId, entityKind ?? requestedKind);
    }
    if (capability === "recognition.identify" && Array.isArray(result.candidates)) {
        return { ...result, candidates: result.candidates.map((item) => stampEntity(item, providerId, itemKind)) };
    }
    if (Array.isArray(result.items)) {
        const next: Record<string, unknown> = { ...result, items: result.items.map((item) => stampEntity(item, providerId, itemKind)) };
        if (record(result.entity)) next.entity = stampEntity(result.entity, providerId, entityKind);
        if (record(result.sheetItem)) next.sheetItem = stampEntity(result.sheetItem, providerId, entityKind ?? "sheet");
        return next;
    }
    return result;
}
