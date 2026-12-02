/** Public V2 reference; display metadata belongs to the provider entity payload. */
export interface PluginEntityRef {
    providerId: string;
    kind: "music" | "album" | "artist" | "sheet" | "lyric" | "chart";
    id: string | number;
}

export function requirePluginEntityRef(value: unknown): PluginEntityRef {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("Expected a V2 entity reference");
    }
    const ref = value as Record<string, unknown>;
    if (Object.keys(ref).length !== 3
        || Object.keys(ref).some((key) => !["providerId", "kind", "id"].includes(key))
        || typeof ref.providerId !== "string" || ref.providerId.length > 128
        || !/^[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+$/.test(ref.providerId)
        || !["music", "album", "artist", "sheet", "lyric", "chart"].includes(ref.kind as string)
        || !(typeof ref.id === "string" && ref.id.length > 0
            || typeof ref.id === "number" && Number.isSafeInteger(ref.id))) {
        throw new Error("Invalid V2 entity reference; expected providerId, kind and a typed ID");
    }
    return { providerId: ref.providerId, kind: ref.kind as PluginEntityRef["kind"], id: ref.id as string | number };
}
