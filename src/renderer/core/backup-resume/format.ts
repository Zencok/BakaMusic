import { isV2Media } from "@/common/media-util";
import { canonicalMusicSnapshot, desktopMusicSnapshot, isEntityId } from "@/common/entity-identity";
import { localPluginName } from "@/common/constant";
import { validateImportSources, validateImportOwnership, importTrackKey } from "../music-sheet/import-sync";

export const BACKUP_SCHEMA = "bakamusic.music-sheet-backup";
export const BACKUP_VERSION = 5;
export const MAX_BACKUP_BYTES = 128 * 1024 * 1024;
export const MAX_BACKUP_SHEETS = 2_000;
export const MAX_BACKUP_TRACKS = 200_000;

export interface IBackupPlugin { srcUrl: string; version: string }
export interface IParsedBackup {
    musicSheets: IMusic.IMusicSheetItem[];
    plugins: IBackupPlugin[];
}
export const MAX_BACKUP_PLUGINS = 1_000;

function isRecord(value: unknown): value is Record<string, unknown> {
    return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function getUtf8Size(value: string) {
    return new TextEncoder().encode(value).byteLength;
}

function assertBoundedString(
    value: unknown,
    name: string,
    maxLength = 8_192,
    allowEmpty = false,
) {
    if (
        typeof value !== "string"
        || (!allowEmpty && !value.length)
        || value.length > maxLength
    ) {
        throw new Error(`Invalid ${name}`);
    }
}

/** Coerce null/undefined titles from legacy DBs; still reject non-strings. */
function normalizeOptionalTitle(value: unknown, name: string) {
    if (value == null) {
        return "";
    }
    assertBoundedString(value, name, 8_192, true);
    return value as string;
}

/**
 * Plugin payloads often store numeric ids. Coerce finite numbers / bigints to
 * strings; reject empty or oversized values.
 */
function coerceIdentityString(value: unknown, maxLength = 512): string | null {
    let text: string | null = null;
    if (typeof value === "string") {
        text = value;
    } else if (typeof value === "number" && Number.isFinite(value)) {
        text = String(value);
    } else if (typeof value === "bigint") {
        text = String(value);
    } else {
        return null;
    }
    if (!text.length || text.length > maxLength) {
        return null;
    }
    return text;
}

function requireIdentityString(
    value: unknown,
    name: string,
    maxLength = 512,
): string {
    const text = coerceIdentityString(value, maxLength);
    if (text === null) {
        throw new Error(`Invalid ${name}`);
    }
    return text;
}

/** Track ids are plugin input, so their JSON scalar type is part of v3. */
function normalizeMusicItemId(value: unknown): string | number | null {
    if (typeof value === "number") {
        return Number.isFinite(value) ? value : null;
    }
    if (typeof value === "bigint") {
        return coerceIdentityString(value);
    }
    if (typeof value === "string") return value.length ? value : null;
    return coerceIdentityString(value);
}

function normalizeMusicItem(musicItem: unknown): IMusic.IMusicItem | null {
    if (!isRecord(musicItem)) {
        return null;
    }
    const id = normalizeMusicItemId(musicItem.id);
    const platform = coerceIdentityString(musicItem.platform);
    if (id === null || platform === null) {
        // Drop unusable tracks instead of failing the whole backup/restore.
        return null;
    }
    if (id === musicItem.id && platform === musicItem.platform) {
        return musicItem as IMusic.IMusicItem;
    }
    return {
        ...musicItem,
        id,
        platform,
    } as IMusic.IMusicItem;
}

function validateMusicSheetList(value: unknown) {
    if (!Array.isArray(value) || value.length > MAX_BACKUP_SHEETS) {
        throw new Error("Invalid backup music sheet list");
    }

    let totalTracks = 0;
    const normalizedSheets = value.map((sheet, sheetIndex) => {
        if (!isRecord(sheet)) {
            throw new Error(`Invalid music sheet at index ${sheetIndex}`);
        }
        const id = isV2Media(sheet) ? normalizeMusicItemId(sheet.id) : requireIdentityString(
            sheet.id,
            `musicSheets[${sheetIndex}].id`,
        );
        if (id === null) throw new Error("Invalid collection identity");
        const platform = requireIdentityString(
            sheet.platform,
            `musicSheets[${sheetIndex}].platform`,
        );
        const title = normalizeOptionalTitle(
            sheet.title,
            `musicSheets[${sheetIndex}].title`,
        );

        validateImportSources(sheet.importSources);
        const ownership = validateImportOwnership(sheet.importOwnership, sheet.importSources);
        const rawMusicList = sheet.musicList ?? [];
        if (!Array.isArray(rawMusicList)) {
            throw new Error(`Invalid music list at sheet ${sheetIndex}`);
        }
        const musicList = rawMusicList
            .map((musicItem) => normalizeMusicItem(musicItem))
            .filter((musicItem): musicItem is IMusic.IMusicItem => Boolean(musicItem));
        const trackKeys = new Set(musicList.map(importTrackKey));
        if (ownership.some((entry) => !trackKeys.has(importTrackKey(entry)))) {
            throw new Error("Ownership refers to a missing track");
        }
        totalTracks += rawMusicList.length;
        if (totalTracks > MAX_BACKUP_TRACKS) {
            throw new Error("Backup contains too many tracks");
        }

        const sheetUnchanged =
            id === sheet.id
            && platform === sheet.platform
            && title === sheet.title
            && musicList.length === rawMusicList.length
            && musicList.every((item, index) => item === rawMusicList[index]);
        if (sheetUnchanged) {
            return sheet as IMusic.IMusicSheetItem;
        }
        return {
            ...sheet,
            id,
            platform,
            title,
            musicList,
        } as IMusic.IMusicSheetItem;
    });

    return normalizedSheets;
}

export function createBackupFileName(createdAt = Date.now()) {
    const timestamp = new Date(createdAt)
        .toISOString()
        .replace(/\.\d{3}Z$/, "Z")
        .replaceAll(":", "-");
    return `BakaMusicBackup-${timestamp}.json`;
}

export function createBackupPayload(
    musicSheets: IMusic.IMusicSheetItem[],
    createdAt = Date.now(),
    plugins: IBackupPlugin[] = [],
) {
    const normalizedSheets = canonicalSheets(musicSheets, true, false, false, true);
    const envelope = {
        schema: BACKUP_SCHEMA,
        version: BACKUP_VERSION,
        createdAt,
        data: { musicSheets: normalizedSheets, plugins: normalizePlugins(plugins) },
    };
    // Validate provenance and membership before a file can leave the application.
    parseBackupDocument(envelope);
    const serialized = JSON.stringify(envelope);
    if (getUtf8Size(serialized) > MAX_BACKUP_BYTES) {
        throw new Error("Backup exceeds the size limit");
    }
    return serialized;
}

export function parseBackupDocument(data: string | Record<string, unknown>): IParsedBackup {
    const serialized = typeof data === "string" ? data : JSON.stringify(data);
    if (getUtf8Size(serialized) > MAX_BACKUP_BYTES) {
        throw new Error("Backup exceeds the size limit");
    }

    const parsed: unknown = typeof data === "string" ? JSON.parse(data) : data;
    if (!isRecord(parsed)) {
        throw new Error("Invalid backup payload");
    }

    const v1 = parsed.schema === undefined && Array.isArray(parsed.musicSheets);
    if (!v1 && (parsed.schema !== BACKUP_SCHEMA || !Number.isInteger(parsed.version)
        || Number(parsed.version) < 2 || Number(parsed.version) > BACKUP_VERSION || !isRecord(parsed.data))) {
        throw new Error("Unsupported backup schema or version");
    }
    const content = v1 ? parsed : parsed.data as Record<string, unknown>;
    const canonical = canonicalSheets(content.musicSheets, v1 || Number(parsed.version) < 5, parsed.version === 2, v1);
    const desktop = canonical.map((sheet) => {
        const result: Record<string, unknown> = { ...sheet, platform: sheet.ownerId,
            musicList: (sheet.musicList as Record<string, unknown>[]).map(desktopMusicSnapshot),
        };
        if (Array.isArray(sheet.importSources)) {
            result.importSources = sheet.importSources.map((source: Record<string, unknown>) => {
                const next: Record<string, unknown> = { ...source, platform: source.providerId,
                    pluginHash: typeof source.desktopPluginHash === "string" ? source.desktopPluginHash : source.providerId,
                };
                delete next.providerId;
                delete next.desktopPluginHash;
                return next;
            });
        }
        if (Array.isArray(sheet.importOwnership)) {
            result.importOwnership = sheet.importOwnership.map(desktopMusicSnapshot);
        }
        return result;
    });
    return { musicSheets: validateMusicSheetList(desktop), plugins: normalizePlugins(content.plugins ?? parsed.plugins) };
}

/** Backwards-compatible sheet-only API; metadata consumers use parseBackupDocument. */
export function parseBackupPayload(data: string | Record<string, unknown>) {
    return parseBackupDocument(data).musicSheets;
}

function normalizePlugins(value: unknown): IBackupPlugin[] {
    if (value == null) return [];
    if (!Array.isArray(value) || value.length > MAX_BACKUP_PLUGINS) throw new Error("Invalid backup plugin list");
    return value.flatMap((plugin) => {
        if (!isRecord(plugin)) return [];
        const srcUrl = coerceIdentityString(plugin.srcUrl, 8_192);
        const version = plugin.version == null ? "0.0.0" : coerceIdentityString(plugin.version, 128);
        return srcUrl && /^https?:\/\//.test(srcUrl) && version ? [{ srcUrl, version }] : [];
    });
}

function canonicalSources(value: unknown, legacy: boolean, desktop: boolean) {
    if (!Array.isArray(value) || value.length > 100) throw new Error("Invalid import sources");
    return value.map((source) => {
        if (!isRecord(source)) throw new Error("Invalid import source");
        const providerId = source.providerId ?? (legacy ? source.platform ?? source.pluginHash : undefined);
        if (typeof providerId !== "string" || !providerId.trim() || providerId.length > 512
            || typeof source.input !== "string" || !source.input.trim() || source.input.length > 1000
            || (!legacy && ("platform" in source || "pluginHash" in source))
            || (legacy && [source.platform, desktop || (source.providerId === undefined && source.platform !== undefined) ? undefined : source.pluginHash]
                .some((alias) => alias !== undefined && alias !== providerId))) {
            throw new Error("Conflicting or invalid import source identity");
        }
        const result: Record<string, unknown> = { ...source, providerId };
        // Old desktop sources keep a script hash separately from their provider.
        // Retain it as metadata, never as a second canonical identity alias.
        if (legacy && typeof source.pluginHash === "string" && source.pluginHash !== providerId) result.desktopPluginHash = source.pluginHash;
        delete result.platform;
        delete result.pluginHash;
        return result;
    });
}

function canonicalSheets(value: unknown, legacy: boolean, stringified: boolean, v1: boolean, desktop = false) {
    if (!Array.isArray(value) || value.length > MAX_BACKUP_SHEETS) throw new Error("Invalid backup music sheet list");
    let total = 0;
    return value.map((sheet, index) => {
        if (!isRecord(sheet)) throw new Error("Invalid backup music sheet");
        const rawOwner = sheet.ownerId ?? (legacy ? sheet.platform ?? (v1 ? localPluginName : undefined) : undefined);
        const ownerId = legacy ? coerceIdentityString(rawOwner) : rawOwner;
        if (!isEntityId(sheet.id) || typeof ownerId !== "string" || !ownerId.trim() || ownerId.length > 512
            || (!legacy && "platform" in sheet)
            || (sheet.ownerId !== undefined && sheet.platform !== undefined && sheet.ownerId !== sheet.platform
                && !(desktop && sheet.platform === localPluginName))) {
            throw new Error("Conflicting or invalid collection identity");
        }
        const title = normalizeOptionalTitle(sheet.title, `musicSheets[${index}].title`);
        const tracks = sheet.musicList ?? [];
        if (!Array.isArray(tracks)) throw new Error("Invalid backup music list");
        total += tracks.length;
        if (total > MAX_BACKUP_TRACKS) throw new Error("Backup contains too many tracks");
        const musicList = tracks.flatMap((track) => {
            if (isRecord(track) && track.providerId !== undefined && track.platform !== undefined && track.providerId !== track.platform) {
                throw new Error("Conflicting backup identity fields");
            }
            if (legacy && (!isRecord(track) || !isEntityId(track.id)
                || typeof (track.providerId ?? track.platform) !== "string" || !(track.providerId ?? track.platform))) return [];
            let input = track;
            if (stringified && isRecord(track) && typeof track.id === "string" && /^-?(0|[1-9]\d*)$/.test(track.id)
                && Number.isSafeInteger(Number(track.id)) && String(Number(track.id)) === track.id) {
                input = { ...track, id: Number(track.id) };
            }
            return [canonicalMusicSnapshot(input, legacy)];
        });
        const result: Record<string, unknown> = { ...sheet, ownerId, title, musicList };
        delete result.platform;
        if (sheet.importSources != null) result.importSources = canonicalSources(sheet.importSources, legacy, desktop);
        else delete result.importSources;
        if (sheet.importOwnership != null) {
            if (!Array.isArray(sheet.importOwnership) || sheet.importOwnership.length > MAX_BACKUP_TRACKS) throw new Error("Invalid import ownership");
            result.importOwnership = sheet.importOwnership.map((entry) => canonicalMusicSnapshot(entry, legacy));
        } else {
            delete result.importOwnership;
        }
        return result;
    });
}
