/** Canonical Flutter/plugin identity. Only entity roots are interpreted. */
export interface IEntityIdentity {
    providerId: string;
    kind: string;
    id: string | number;
}

export function isEntityId(value: unknown): value is string | number {
    return (typeof value === "string" && value.length > 0)
        || (typeof value === "number" && Number.isSafeInteger(value));
}

export function canonicalMusicSnapshot(value: unknown, legacy = false): Record<string, unknown> {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("Invalid backup music entity");
    }
    const item = value as Record<string, unknown>;
    if (item.providerId !== undefined && item.platform !== undefined && item.providerId !== item.platform) {
        throw new Error("Conflicting backup identity fields");
    }
    const providerId = item.providerId ?? (legacy ? item.platform : undefined);
    if ((!legacy && "platform" in item)
        || typeof providerId !== "string" || !providerId.trim() || providerId.length > 512
        || !isEntityId(item.id) || (item.kind !== undefined && item.kind !== "music")
        || (!legacy && item.kind !== "music")) {
        throw new Error("Invalid backup music identity");
    }
    const result: Record<string, unknown> = { ...item, providerId, kind: "music" };
    delete result.platform;
    return result;
}

/** Desktop persistence still indexes platform; keep canonical fields for typed IDs. */
export function desktopMusicSnapshot(value: Record<string, unknown>): IMusic.IMusicItem {
    return { ...value, platform: value.providerId } as IMusic.IMusicItem;
}
