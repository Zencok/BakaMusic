import {
    getInternalData,
    getMediaPrimaryKey,
    setInternalData,
} from "@/common/media-util";
import { LRUCache } from "lru-cache";
import musicSheetDB from "../music-sheet/database";
import PluginManager from "@shared/plugin-manager/renderer";

const linkLyricCache = new LRUCache({
    max: 500,
    allowStale: false,
});

const linkLyricKey = "associatedLrc";
let migrationBlocked = false;
let cacheRevision = 0;

export function clearLinkedLyricCache() {
    cacheRevision++;
    linkLyricCache.clear();
}

export function beginLinkedLyricIdentityMigration() {
    migrationBlocked = true;
    clearLinkedLyricCache();
    return () => {
        migrationBlocked = false;
    };
}

export async function linkLyric(
    from: IMusic.IMusicItem,
    to: IMusic.IMusicItem,
) {
    if (migrationBlocked) {
        throw new Error("plugin_migration_busy");
    }
    // 如果歌曲已经入库，更新数据库中的meta信息
    const filteredMusicItem: IMedia.IUnique = {
        platform: to.platform,
        id: to.id,
        ...(to.providerId === to.platform ? { providerId: to.providerId, kind: "music" } : {}),
    };
    for (const toPk of PluginManager.getPluginPrimaryKey(to)) {
        filteredMusicItem[toPk] = to[toPk];
    }
    const fromPk = getMediaPrimaryKey(from);
    linkLyricCache.set(fromPk, filteredMusicItem);

    try {
        await musicSheetDB.transaction("rw", musicSheetDB.musicStore, async () => {
            const musicItem = await musicSheetDB.musicStore.get([
                from.platform,
                from.id,
            ]);
            if (musicItem) {
                await musicSheetDB.musicStore.put(
                    setInternalData(musicItem, linkLyricKey, filteredMusicItem, true),
                );
            }
        });
    } catch {
        return;
    }
}

export async function unlinkLyric(musicItem: IMusic.IMusicItem) {
    if (migrationBlocked) {
        throw new Error("plugin_migration_busy");
    }
    const pk = getMediaPrimaryKey(musicItem);
    const cachedItem = linkLyricCache.get(pk);
    if (cachedItem) {
        linkLyricCache.delete(pk);
    }

    try {
        await musicSheetDB.transaction("rw", musicSheetDB.musicStore, async () => {
            const dbMusicItem = await musicSheetDB.musicStore.get([
                musicItem.platform,
                musicItem.id,
            ]);
            if (dbMusicItem) {
                await musicSheetDB.musicStore.put(
                    setInternalData(dbMusicItem, linkLyricKey, undefined, true),
                );
            }
        });
    } catch {
        return;
    }
}

export async function getLinkedLyric(musicItem: IMusic.IMusicItem) {
    const revision = cacheRevision;
    const pk = getMediaPrimaryKey(musicItem);

    const cachedItem = linkLyricCache.get(pk);

    if (cachedItem) {
        return cachedItem as IMusic.IMusicItem;
    }
    try {
        const result = await musicSheetDB.transaction(
            "r",
            musicSheetDB.musicStore,
            async () => {
                const dbMusicItem = await musicSheetDB.musicStore.get([
                    musicItem.platform,
                    musicItem.id,
                ]);
                if (dbMusicItem) {
                    const linkedLyric = getInternalData(dbMusicItem, linkLyricKey);
                    return linkedLyric;
                }
            },
        );
        if (result && revision === cacheRevision) {
            linkLyricCache.set(pk, result);
            return result;
        }
    } catch {
        return null;
    }
    return null;
}
