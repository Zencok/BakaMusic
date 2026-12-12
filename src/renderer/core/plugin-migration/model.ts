import { localPluginName, musicRefSymbol } from "@/common/constant";
import { getMediaPrimaryKey } from "@/common/media-util";
import { isEntityId } from "@/common/entity-identity";
import type { ISheetMusicRelation, IStoredMusicItem } from "../music-sheet/database";
import type { IListeningStatisticsState } from "../listening-statistics/model";

export type PluginAliases = Readonly<Record<string, string>>;

/** Database keys preserve the scalar type even for a pre-V2 provider. */
export function identityKey(item: Pick<IMedia.IMediaBase, "platform" | "id">) {
    return JSON.stringify([item.platform, item.id]);
}

function union<T>(left: T[] = [], right: T[] = []) {
    return [...new Set([...left, ...right])];
}

function owns(object: object, key: PropertyKey) {
    return Object.prototype.hasOwnProperty.call(object, key);
}

export class PluginIdentityMapper {
    readonly aliases: PluginAliases;
    readonly keyChanges = new Map<string, Set<string>>();
    private readonly targets: Set<string>;

    constructor(aliases: PluginAliases) {
        if (!aliases || typeof aliases !== "object" || Array.isArray(aliases)) {
            throw new Error("plugin_migration_invalid_aliases");
        }
        const entries = Object.entries(aliases);
        if (!entries.length || entries.length > 100 || entries.some(([from, to]) =>
            !from || typeof to !== "string" || !to || from === to
            || from === localPluginName || to === localPluginName
            || owns(aliases, to))) {
            throw new Error("plugin_migration_invalid_aliases");
        }
        this.aliases = Object.freeze(Object.fromEntries(entries));
        this.targets = new Set(entries.map(([, to]) => to));
    }

    plugin(value: string) {
        return owns(this.aliases, value) ? this.aliases[value] : value;
    }

    sourceKey(key: string) {
        try {
            const parsed: unknown = JSON.parse(key);
            if (Array.isArray(parsed) && parsed.length === 2
                && typeof parsed[0] === "string" && typeof parsed[1] === "string") {
                return JSON.stringify([this.plugin(parsed[0]), parsed[1]]);
            }
        } catch {
            // Unrecognized historical keys remain intact rather than being guessed.
        }
        return key;
    }

    private remember(before: IMedia.IMediaBase, after: IMedia.IMediaBase) {
        const oldKey = getMediaPrimaryKey(before);
        const newKey = getMediaPrimaryKey(after);
        if (oldKey !== newKey) {
            const values = this.keyChanges.get(oldKey) ?? new Set<string>();
            values.add(newKey);
            this.keyChanges.set(oldKey, values);
        }
    }

    /** Only application-owned identity boundaries are visited; provider payloads stay opaque. */
    media<T extends IMedia.IMediaBase>(item: T, keepIdentity = false, defaultKind = "music"): T {
        const mapped: IMedia.IMediaBase = { ...item };
        if (!keepIdentity && item.platform !== localPluginName) {
            mapped.platform = this.plugin(item.platform);
            if (owns(this.aliases, item.platform) || this.targets.has(item.platform)) {
                if (item.providerId !== undefined && (typeof item.providerId !== "string"
                    || this.plugin(item.providerId) !== mapped.platform)) {
                    throw new Error("plugin_migration_conflicting_identity");
                }
                if (!isEntityId(item.id) || (item.kind !== undefined
                    && !["music", "lyric", "album", "artist", "sheet", "chart"].includes(item.kind))) {
                    throw new Error("plugin_migration_conflicting_identity");
                }
                mapped.providerId = mapped.platform;
                mapped.kind = item.kind ?? defaultKind;
            }
            if (item.ownerId === item.platform) mapped.ownerId = mapped.platform;
            this.remember(item, mapped);
        }
        for (const key of ["$pluginDelegateId", "$pluginDelegateHash"]) {
            if (typeof item[key] === "string") {
                (mapped as IMedia.IMediaBase)[key] = this.plugin(item[key]);
            }
        }
        if (item.$?.associatedLrc && typeof item.$.associatedLrc.platform === "string") {
            mapped.$ = { ...item.$, associatedLrc: this.media(item.$.associatedLrc, false, "lyric") };
        }
        return mapped as T;
    }

    collection<T extends IMedia.IMediaBase>(item: T, keepIdentity = false): T {
        const mapped: IMedia.IMediaBase = this.media(item, keepIdentity,
            item.$$favoriteType === "album" ? "album" : "sheet");
        // Imported metadata may name a remote owner while SQL owns the local sheet.
        if (typeof item.ownerId === "string") mapped.ownerId = this.plugin(item.ownerId);
        if (Array.isArray(item.importSources)) {
            const sources = item.importSources.map((source: IMusic.IImportedSheetSource & { providerId?: string }) => {
                const platform = this.plugin(source.platform);
                const matched = owns(this.aliases, source.platform) || this.targets.has(source.platform);
                if (matched && source.providerId !== undefined && (typeof source.providerId !== "string"
                    || this.plugin(source.providerId) !== platform)) {
                    throw new Error("plugin_migration_conflicting_identity");
                }
                return {
                    ...source,
                    pluginHash: this.plugin(source.pluginHash),
                    platform,
                    ...(matched ? { providerId: platform } : {}),
                };
            });
            mapped.importSources = [...new Map(sources.map((source: IMusic.IImportedSheetSource) =>
                [JSON.stringify([source.platform, source.input]), source])).values()];
        }
        if (Array.isArray(item.musicList)) {
            mapped.musicList = this.mediaList(item.musicList);
        }
        if (Array.isArray(item.importOwnership)) {
            const ownership = new Map<string, IMusic.ISheetTrackOwnership>();
            for (const entry of item.importOwnership as IMusic.ISheetTrackOwnership[]) {
                const next = {
                    ...this.media(entry),
                    sourceKeys: union(entry.sourceKeys.map((key) => this.sourceKey(key))),
                };
                const key = identityKey(next);
                const previous = ownership.get(key);
                ownership.set(key, previous ? {
                    ...previous,
                    manual: previous.manual || next.manual,
                    sourceKeys: union(previous.sourceKeys, next.sourceKeys),
                } : next);
            }
            mapped.importOwnership = [...ownership.values()];
        }
        return mapped as T;
    }

    mediaList<T extends IMedia.IMediaBase>(items: T[]): T[] {
        return this.mapList(items, false);
    }

    collectionList<T extends IMedia.IMediaBase>(items: T[]): T[] {
        return this.mapList(items, true);
    }

    private mapList<T extends IMedia.IMediaBase>(items: T[], collection: boolean): T[] {
        const result = new Map<string, T>();
        for (const item of items) {
            const next = collection ? this.collection(item) : this.media(item);
            const key = identityKey(next);
            const existing = result.get(key);
            result.set(key, existing ? mergeMedia(existing, next, collection) : next);
        }
        return [...result.values()];
    }

    relation(relation: ISheetMusicRelation): ISheetMusicRelation {
        const identity = this.media({ platform: relation.platform, id: relation.musicId,
            ...(relation.providerId !== undefined ? { providerId: relation.providerId } : {}),
        });
        return {
            ...relation,
            platform: identity.platform,
            ...(identity.providerId !== undefined ? { providerId: identity.providerId } : {}),
            sourceKeys: union((relation.sourceKeys ?? []).map((key) => this.sourceKey(key))),
        };
    }

    statistics(state: IListeningStatisticsState): IListeningStatisticsState {
        const entries: IListeningStatisticsState["entries"] = {};
        const keys = new Map<string, string>();
        for (const [oldKey, entry] of Object.entries(state.entries)) {
            const musicItem = this.media(entry.musicItem);
            const key = getMediaPrimaryKey(musicItem);
            keys.set(oldKey, key);
            const existing = entries[key];
            entries[key] = existing ? {
                // Statistics contain historical display snapshots, not download ownership.
                musicItem: existing.lastPlayedAt > entry.lastPlayedAt ? existing.musicItem : musicItem,
                playCount: existing.playCount + entry.playCount,
                firstPlayedAt: Math.min(existing.firstPlayedAt, entry.firstPlayedAt),
                lastPlayedAt: Math.max(existing.lastPlayedAt, entry.lastPlayedAt),
            } : { ...entry, musicItem };
        }
        return {
            ...state,
            entries,
            recentKeys: union(state.recentKeys.map((key) => keys.get(key) ?? key)),
        };
    }

    offsets(offsets: Record<string, number>) {
        const result = { ...offsets };
        for (const [key, value] of Object.entries(offsets)) {
            let targets = this.keyChanges.get(key);
            if (!targets) {
                try {
                    const parsed: unknown = JSON.parse(key);
                    if (Array.isArray(parsed) && parsed.length === 2
                        && typeof parsed[0] === "string" && owns(this.aliases, parsed[0])
                        && ["string", "number"].includes(typeof parsed[1])) {
                        targets = new Set([getMediaPrimaryKey({ platform: this.plugin(parsed[0]), id: parsed[1] })]);
                    }
                } catch {
                    // A legacy key alone cannot prove whether its id was a string or number.
                }
            }
            if (!targets) {
                continue;
            }
            if (targets.size !== 1) {
                throw new Error("plugin_migration_collision");
            }
            const [target] = targets;
            if (owns(result, target) && result[target] !== value) {
                throw new Error("plugin_migration_collision");
            }
            result[target] = value;
            delete result[key];
        }
        return result;
    }
}

/** Prefer the existing destination's display metadata; backups retain both originals. */
export function mergeMedia<T extends IMedia.IMediaBase>(preferred: T, incoming: T, collection = false): T {
    const left = preferred.$ ?? {};
    const right = incoming.$ ?? {};
    if ((left.downloadData?.path && right.downloadData?.path
        && left.downloadData.path !== right.downloadData.path)
        || (left.associatedLrc && right.associatedLrc
            && identityKey(left.associatedLrc) !== identityKey(right.associatedLrc))) {
        throw new Error("plugin_migration_collision");
    }
    const result: IMedia.IMediaBase = { ...incoming, ...preferred };
    if (preferred.$ || incoming.$) {
        result.$ = {
            ...right,
            ...left,
            ...(left.associatedLrc || right.associatedLrc ? {
                associatedLrc: left.associatedLrc ?? right.associatedLrc,
            } : {}),
            ...(left.downloadData || right.downloadData ? {
                downloadData: { ...right.downloadData, ...left.downloadData },
            } : {}),
        };
    }
    if (collection && (preferred.musicList || incoming.musicList)) {
        const tracks = new Map<string, IMusic.IMusicItem>();
        for (const track of [...(preferred.musicList ?? []), ...(incoming.musicList ?? [])]) {
            const key = identityKey(track);
            const previous = tracks.get(key);
            tracks.set(key, previous ? mergeMedia(previous, track) : track);
        }
        result.musicList = [...tracks.values()];
    }
    for (const field of collection ? ["importSources", "importOwnership"] as const : []) {
        if (preferred[field] || incoming[field]) {
            const items = new Map<string, any>();
            for (const item of [...(preferred[field] ?? []), ...(incoming[field] ?? [])]) {
                const key = field === "importSources" ? JSON.stringify([item.platform, item.input]) : identityKey(item);
                const previous = items.get(key);
                items.set(key, previous && field === "importOwnership" ? {
                    ...item, ...previous,
                    manual: previous.manual || item.manual,
                    sourceKeys: union(previous.sourceKeys, item.sourceKeys),
                } : previous ?? item);
            }
            result[field] = [...items.values()];
        }
    }
    return result as T;
}

export interface LibrarySnapshot {
    sheets: IMusic.IDBMusicSheetItem[];
    music: IStoredMusicItem[];
    relations: ISheetMusicRelation[];
    localMusic: Array<IMusic.IMusicItem & { $$localPath: string }>;
}

export function remapLibrary(snapshot: LibrarySnapshot, downloaded: IMedia.IMediaBase[], mapper: PluginIdentityMapper): LibrarySnapshot {
    const relations = new Map<string, ISheetMusicRelation>();
    for (const original of snapshot.relations) {
        const next = mapper.relation(original);
        const key = JSON.stringify([next.sheetId, next.platform, next.musicId]);
        const previous = relations.get(key);
        if (previous) {
            const earliest = previous.position <= next.position ? previous : next;
            relations.set(key, {
                ...earliest,
                addedAt: Math.min(previous.addedAt, next.addedAt),
                manual: (previous.manual ?? true) || (next.manual ?? true),
                sourceKeys: union(previous.sourceKeys, next.sourceKeys),
            });
        } else {
            relations.set(key, next);
        }
    }
    const references = new Map<string, number>();
    for (const relation of relations.values()) {
        const key = identityKey({ platform: relation.platform, id: relation.musicId });
        references.set(key, (references.get(key) ?? 0) + 1);
    }
    for (const item of mapper.mediaList(downloaded)) {
        const key = identityKey(item);
        references.set(key, (references.get(key) ?? 0) + 1);
    }
    const music = new Map<string, IStoredMusicItem>();
    // Existing destination wins display metadata regardless of IndexedDB iteration order.
    const ordered = [...snapshot.music].sort((a, b) =>
        Number(owns(mapper.aliases, a.platform)) - Number(owns(mapper.aliases, b.platform)));
    const affected = new Set<string>();
    for (const item of ordered) {
        const next = mapper.media(item);
        const key = identityKey(next);
        if (next.platform !== item.platform) {
            affected.add(key);
        }
        const existing = music.get(key);
        music.set(key, existing ? mergeMedia(existing, next) : next);
    }
    for (const key of affected) {
        const item = music.get(key);
        if (item) {
            item[musicRefSymbol] = references.get(key) ?? 0;
        }
    }
    return {
        sheets: snapshot.sheets.map((sheet) => mapper.collection(sheet, true)),
        music: [...music.values()],
        relations: [...relations.values()],
        localMusic: snapshot.localMusic.map((item) => mapper.media(item, true)),
    };
}
