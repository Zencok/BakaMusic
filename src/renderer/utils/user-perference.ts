import Dexie, { Table } from "dexie";
import EventEmitter from "eventemitter3";
import { useEffect, useState } from "react";

const basicType = ["number", "string", "boolean", "null", "undefined"];

const ee = new EventEmitter();

enum EvtNames {
    USER_PREFERENCE_UPDATE = "USER_PREFERENCE_UPDATE",
}

export function setUserPreference<K extends keyof IUserPreference.IType>(
    key: K,
    value: IUserPreference.IType[K],
) {
    try {
        let newValue;
        const valueType = value === null ? "null" : typeof value;
        if (basicType.includes(valueType)) {
            newValue = value as any;
        } else {
            newValue = JSON.stringify(value);
        }
        localStorage.setItem(key, newValue as any);
        ee.emit(EvtNames.USER_PREFERENCE_UPDATE, key, value);
    } catch {
    // 设置失败
    }
}

export function removeUserPreference(key: keyof IUserPreference.IType) {
    try {
        localStorage.removeItem(key);
        ee.emit(EvtNames.USER_PREFERENCE_UPDATE, key, null);
    } catch {
        return;
    }
}

export function getUserPreference<K extends keyof IUserPreference.IType>(
    key: K,
): IUserPreference.IType[K] | null {
    let rawData = null;
    try {
        rawData = localStorage.getItem(key);
        if (!rawData) {
            return null;
        }
        return JSON.parse(rawData);
    } catch {
        return rawData as any;
    }
}

export function useUserPreference<K extends keyof IUserPreference.IType>(
    key: K,
) {
    const [state, _setState] = useState(getUserPreference(key));

    function setState(newState: IUserPreference.IType[K] | null) {
        if (newState === null) {
            removeUserPreference(key);
            return;
        }
        setUserPreference(key, newState);
    }

    useEffect(() => {
        const updateFn = (updateKey: K, value: IUserPreference.IType[K] | null) => {
            if (key === updateKey) {
                _setState(value);
            }
        };

        const updateFnStorage = (e: StorageEvent) => {
            if (e.key === key) {
                try {
                    if (e.newValue === null) {
                        _setState(null);
                        return;
                    }
                    _setState(JSON.parse(e.newValue));
                } catch {
                    _setState(e.newValue as any);
                }
            }
        };

        ee.on(EvtNames.USER_PREFERENCE_UPDATE, updateFn);
        window.addEventListener("storage", updateFnStorage);

        return () => {
            ee.off(EvtNames.USER_PREFERENCE_UPDATE, updateFn);
            window.removeEventListener("storage", updateFnStorage);
        };
    }, [key]);

    return [state, setState] as const;
}

/** 比较大的数据 */

class UserPreferenceDB extends Dexie {
    // 歌单信息，其中musiclist只存有platform和id
    perference!: Table<Record<string, any>>;

    constructor() {
        super("userPerferenceDB");
        this.version(1.0).stores({
            perference: "&key",
        });
    }
}

const upDB = new UserPreferenceDB();

/** Migration paths must observe storage failures instead of treating them as empty data. */
export async function getUserPreferenceIDBChecked<K extends keyof IUserPreference.IDBType>(key: K): Promise<IUserPreference.IDBType[K] | null> {
    return (await upDB.perference.get(key))?.value ?? null;
}

export async function transformUserPreferencesChecked(
    keys: ReadonlyArray<keyof IUserPreference.IDBType>,
    transform: (key: keyof IUserPreference.IDBType, value: any) => any,
    beforeWrite: (rows: Array<{ key: string; value: any }>) => Promise<unknown>,
) {
    const changes = await upDB.transaction("rw", upDB.perference, async () => {
        const rows = (await upDB.perference.bulkGet([...keys]))
            .filter((row): row is { key: keyof IUserPreference.IDBType; value: any } => !!row);
        const mapped = rows.map((row) => ({ key: row.key, value: transform(row.key, row.value) }));
        await Dexie.waitFor(beforeWrite(rows));
        await upDB.perference.bulkPut(mapped);
        return mapped;
    });
    for (const row of changes) {
        dbKeyUpdateCbs.get(row.key)?.forEach((callback) => callback(row.value));
    }
}

export async function removeLegacyStatisticsPreferencesChecked() {
    await upDB.perference.bulkDelete(["listeningStatistics", "recentlyPlayList", "playCountMap"]);
}

export function setUserPreferenceChecked<K extends keyof IUserPreference.IType>(key: K, value: IUserPreference.IType[K]) {
    const serialized = value !== null && typeof value === "object" ? JSON.stringify(value) : String(value);
    localStorage.setItem(key, serialized);
    ee.emit(EvtNames.USER_PREFERENCE_UPDATE, key, value);
}

export function getUserPreferenceChecked<K extends keyof IUserPreference.IType>(key: K): IUserPreference.IType[K] | null {
    const raw = localStorage.getItem(key);
    if (raw === null) {
        return null;
    }
    // Strings are intentionally stored without JSON quotes by the established accessor.
    if (key === "playByIdPluginHash" || key === "importMusicSheetPluginHash") {
        return raw as IUserPreference.IType[K];
    }
    return JSON.parse(raw) as IUserPreference.IType[K];
}

const dbKeyUpdateCbs = new Map<
    keyof IUserPreference.IDBType,
    Set<(...args: any) => void>
>();

export async function setUserPreferenceIDB<
    K extends keyof IUserPreference.IDBType,
>(key: K, value: IUserPreference.IDBType[K]) {
    try {
        await upDB.transaction("readwrite", upDB.perference, async () => {
            await upDB.perference.put({
                key,
                value,
            });
        });
        const cb = dbKeyUpdateCbs.get(key);
        cb?.forEach((it) => it?.(value));
        return true;
    } catch {
        return false;
    }
}

export async function getUserPreferenceIDB<
    K extends keyof IUserPreference.IDBType,
>(key: K): Promise<IUserPreference.IDBType[K] | null> {
    try {
        return (
            (
                await upDB.transaction("readonly", upDB.perference, async () => {
                    return await upDB.perference.get(key);
                })
            )?.value ?? null
        );
    } catch {
        return null;
    }
}

export async function removeUserPreferenceIDB<
    K extends keyof IUserPreference.IDBType,
>(key: K) {
    try {
        await upDB.perference.delete(key);
        const cb = dbKeyUpdateCbs.get(key);
        cb?.forEach((it) => it?.(null));
        return true;
    } catch {
        return false;
    }
}

export async function bulkPutUserPreferencesIDB(
    rows: Array<{ key: string; value: unknown }>,
) {
    if (!rows.length) {
        return;
    }
    await upDB.transaction("readwrite", upDB.perference, async () => {
        await upDB.perference.bulkPut(rows);
    });
}
