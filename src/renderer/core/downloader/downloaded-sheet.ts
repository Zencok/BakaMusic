import {
    getInternalData,
    getMediaPrimaryKey,
    isSameMedia,
    setInternalData,
} from "@/common/media-util";
import Store from "@/common/store";
import {
    getUserPreferenceIDB,
    getUserPreferenceIDBChecked,
    setUserPreferenceIDB,
} from "@/renderer/utils/user-perference";
import musicSheetDB from "../music-sheet/database";
import { internalDataKey, musicRefSymbol } from "@/common/constant";
import { useEffect, useState } from "react";
import { DownloadEvts, ee } from "./ee";
import { fsUtil } from "@shared/utils/renderer";
import { toError } from "@/common/error-util";

const downloadedMusicListStore = new Store<IMusic.IMusicItem[]>([]);
const downloadedSet = new Set<string>();
let identityWritesBlocked = false;
let pendingIdentityWrites = 0;

export function blockDownloadedIdentityWrites(blocked: boolean) {
    if (blocked && pendingIdentityWrites) {
        throw new Error("plugin_migration_busy");
    }
    identityWritesBlocked = blocked;
}

// 在初始化歌单时一起初始化
export async function setupDownloadedMusicList() {
    const downloadedPKs = (await getUserPreferenceIDB("downloadedList")) ?? [];
    const downloadedDetails = await getDownloadedDetails(downloadedPKs);
    await migrateDownloadCompletedAt(downloadedDetails);
    downloadedMusicListStore.setValue(downloadedDetails);
    downloadedSet.clear();
    downloadedPKs.forEach((it) => {
        downloadedSet.add(getMediaPrimaryKey(it));
    });
}

/** Reload migration results without swallowing an IndexedDB read error. */
export async function reloadDownloadedMusicAfterMigration() {
    const identities = await getUserPreferenceIDBChecked("downloadedList") ?? [];
    const details = await getDownloadedDetails(identities);
    const previous = downloadedMusicListStore.getValue();
    downloadedSet.clear();
    identities.forEach((item) => downloadedSet.add(getMediaPrimaryKey(item)));
    downloadedMusicListStore.setValue(details);
    ee.emit(DownloadEvts.RemoveDownload, previous);
    ee.emit(DownloadEvts.Downloaded, details);
}

async function migrateDownloadCompletedAt(
    musicItems: Array<IMusic.IMusicItem & { [musicRefSymbol]: number }>,
) {
    let completedAtCursor = 0;
    const changedItems: Array<IMusic.IMusicItem & { [musicRefSymbol]: number }> = [];

    musicItems.forEach((musicItem) => {
        const downloadData = getInternalData<IMusic.IMusicItemInternalData>(
            musicItem,
            "downloadData",
        );
        if (!downloadData) {
            return;
        }

        const completedAt = downloadData.completedAt;
        if (typeof completedAt === "number" && Number.isFinite(completedAt) && completedAt > 0) {
            completedAtCursor = Math.max(completedAtCursor, completedAt);
            return;
        }

        completedAtCursor++;
        setInternalData<IMusic.IMusicItemInternalData>(
            musicItem,
            "downloadData",
            { ...downloadData, completedAt: completedAtCursor },
        );
        changedItems.push(musicItem);
    });

    if (changedItems.length) {
        await musicSheetDB.musicStore.bulkPut(changedItems);
    }
}

async function getDownloadedDetails(mediaBases: IMedia.IMediaBase[]) {
    return await musicSheetDB.transaction(
        "readonly",
        musicSheetDB.musicStore,
        async () => {
            const musicDetailList = await musicSheetDB.musicStore.bulkGet(
                mediaBases.map((item) => [item.platform, item.id]),
            );

            return musicDetailList.filter((item): item is IMusic.IMusicItem & { [musicRefSymbol]: number } => Boolean(item));
        },
    );
}

function primaryKeyMap(media: IMedia.IMediaBase) {
    return {
        platform: media.platform,
        id: media.id,
    };
}

// 添加到已下载完成的列表中
export async function addDownloadedMusicToList(
    musicItems: IMusic.IMusicItem | IMusic.IMusicItem[],
) {
    if (identityWritesBlocked) {
        throw new Error("plugin_migration_busy");
    }
    pendingIdentityWrites++;
    try {
        return await addDownloadedMusicToListImpl(musicItems);
    } finally {
        pendingIdentityWrites--;
    }
}

async function addDownloadedMusicToListImpl(
    musicItems: IMusic.IMusicItem | IMusic.IMusicItem[],
) {
    const _musicItems = Array.isArray(musicItems) ? musicItems : [musicItems];
    try {
        // 筛选出不在列表中的项目
        const validMusicItems = _musicItems.filter(
            (item) => !downloadedSet.has(getMediaPrimaryKey(item)),
        );

        await musicSheetDB.transaction("rw", musicSheetDB.musicStore, async () => {
            // 寻找已入库的音乐项目
            const allMusic = await musicSheetDB.musicStore.bulkGet(
                validMusicItems.map((item) => [item.platform, item.id]),
            );
            const normalizedMusic = allMusic.map((mi, index) => {
                const validMusicItem = validMusicItems[index];
                if (!validMusicItem) {
                    return null;
                }
                if (mi) {
                    mi[musicRefSymbol] += 1;
                    mi[internalDataKey] = {
                        ...(mi[internalDataKey] ?? {}),
                        ...(validMusicItem[internalDataKey] ?? {}),
                    };
                    return mi;
                } else {
                    return {
                        ...validMusicItem,
                        [musicRefSymbol]: 1,
                    };
                }
            }).filter((item): item is IMusic.IMusicItem & { [musicRefSymbol]: number } => Boolean(item));
            await musicSheetDB.musicStore.bulkPut(normalizedMusic);
            downloadedMusicListStore.setValue((prev) => [...prev, ...normalizedMusic]);
            normalizedMusic.forEach((it) => {
                downloadedSet.add(getMediaPrimaryKey(it));
            });
            ee.emit(DownloadEvts.Downloaded, normalizedMusic);
            setUserPreferenceIDB(
                "downloadedList",
                downloadedMusicListStore.getValue().map(primaryKeyMap),
            );
            return true;
        });
    } catch {
        return false;
    }
}

export async function removeDownloadedMusic(
    musicItems: IMusic.IMusicItem | IMusic.IMusicItem[],
    removeFile = false,
): Promise<ICommon.ICommonReturnType> {
    if (identityWritesBlocked) {
        throw new Error("plugin_migration_busy");
    }
    pendingIdentityWrites++;
    try {
        return await removeDownloadedMusicImpl(musicItems, removeFile);
    } finally {
        pendingIdentityWrites--;
    }
}

async function removeDownloadedMusicImpl(
    musicItems: IMusic.IMusicItem | IMusic.IMusicItem[],
    removeFile: boolean,
): Promise<ICommon.ICommonReturnType> {
    const _musicItems = Array.isArray(musicItems) ? musicItems : [musicItems];
    const removedPrimaryKeys = new Set(
        _musicItems.map((item) => getMediaPrimaryKey(item)),
    );

    let message: string | null = null;

    try {
        // 1. 获取全部详细信息
        const toBeRemovedMusicDetail = await musicSheetDB.transaction(
            "r",
            musicSheetDB.musicStore,
            async () => {
                return await musicSheetDB.musicStore.bulkGet(
                    _musicItems.map((item) => [item.platform, item.id]),
                );
            },
        );
        // 2. 删除文件，事务中删除会报错
        let removeResults: boolean[] = [];
        if (removeFile) {
            removeResults = await Promise.all(
                toBeRemovedMusicDetail.map((it) => {
                    try {
                        if (!it) {
                            return false;
                        }
                        const downloadData = getInternalData<IMusic.IMusicItemInternalData>(it, "downloadData");
                        if (!downloadData?.path) {
                            return false;
                        }
                        return fsUtil.rimraf(
                            downloadData.path,
                        );
                    } catch (e) {
                        // 删除失败
                        message = "部分歌曲删除失败 " + toError(e).message;
                        return false;
                    }
                }),
            );
        }
        // 3. 修改数据库
        await musicSheetDB.transaction("rw", musicSheetDB.musicStore, async () => {
            const needDelete: any[] = [];
            const needUpdate: any[] = [];
            await Promise.all(
                toBeRemovedMusicDetail.map(async (musicItem, index) => {
                    if (!musicItem) {
                        return;
                    }
                    // 1. 如果本地文件删除失败
                    if (removeFile && !removeResults[index]) {
                        return;
                    }
                    // 只从歌单中删除，引用-1
                    musicItem[musicRefSymbol]--;
                    if (musicItem[musicRefSymbol] === 0) {
                        needDelete.push([musicItem.platform, musicItem.id]);
                    } else {
                        // 清空下载
                        setInternalData<IMusic.IMusicItemInternalData>(
                            musicItem,
                            "downloadData",
                            undefined,
                        );
                        needUpdate.push(musicItem);
                    }
                }),
            );
            await musicSheetDB.musicStore.bulkDelete(needDelete);
            await musicSheetDB.musicStore.bulkPut(needUpdate);

            downloadedMusicListStore.setValue((prev) =>
                prev.filter((item) =>
                    !removedPrimaryKeys.has(getMediaPrimaryKey(item))),
            );
            // 触发事件
            ee.emit(DownloadEvts.RemoveDownload, _musicItems);
            _musicItems.forEach((it) => {
                downloadedSet.delete(getMediaPrimaryKey(it));
            });
            setUserPreferenceIDB(
                "downloadedList",
                downloadedMusicListStore.getValue(),
            );
        });
    } catch (e) {
        message = "删除失败 " + toError(e).message;
    }
    if (message) {
        return [
            false,
            {
                msg: message,
            },
        ];
    } else {
        return [true];
    }
}

export function isDownloaded(musicItem: IMedia.IMediaBase) {
    return musicItem ? downloadedSet.has(getMediaPrimaryKey(musicItem)) : false;
}

export const useDownloadedMusicList = downloadedMusicListStore.useValue;

export function useDownloaded(musicItem: IMedia.IMediaBase) {
    const [downloaded, setDownloaded] = useState(isDownloaded(musicItem));

    useEffect(() => {
        const dlCb = (musicItems: IMusic.IMusicItem | IMusic.IMusicItem[]) => {
            if (Array.isArray(musicItems)) {
                setDownloaded(
                    (prev) =>
                        prev ||
                        musicItems.findIndex((it) => isSameMedia(it, musicItem)) !== -1,
                );
            } else {
                setDownloaded((prev) => prev || isSameMedia(musicItem, musicItems));
            }
        };

        const rmCb = (musicItems: IMusic.IMusicItem | IMusic.IMusicItem[]) => {
            if (Array.isArray(musicItems)) {
                setDownloaded(
                    (prev) =>
                        prev &&
                        musicItems.findIndex((it) => isSameMedia(it, musicItem)) === -1,
                );
            } else {
                setDownloaded((prev) => prev && !isSameMedia(musicItem, musicItems));
            }
        };

        if (musicItem) {
            setDownloaded(isDownloaded(musicItem));
        }

        ee.on(DownloadEvts.Downloaded, dlCb);
        ee.on(DownloadEvts.RemoveDownload, rmCb);

        return () => {
            ee.off(DownloadEvts.Downloaded, dlCb);
            ee.off(DownloadEvts.RemoveDownload, rmCb);
        };
    }, [musicItem]);

    return downloaded;
}
