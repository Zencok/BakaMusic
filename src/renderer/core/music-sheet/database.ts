import { musicRefSymbol } from "@/common/constant";
import Dexie, { type Table } from "dexie";

export interface ISheetMusicRelation {
    sheetId: string | number;
    platform: string;
    musicId: string | number;
    /** Canonical restored entities retain typed IDs in historical namespaces. */
    providerId?: string;
    position: number;
    addedAt: number;
    batchIndex: number;
    manual?: boolean;
    sourceKeys?: string[];
}

export type IStoredMusicItem = IMusic.IMusicItem & {
    [musicRefSymbol]: number;
};

class MusicSheetDB extends Dexie {
    /** `sheet` entity: metadata only; tracks live in `sheetMusic`. */
    sheets!: Table<IMusic.IDBMusicSheetItem, string | number>;
    /** `music` entity shared by sheets and the downloaded library. */
    musicStore!: Table<IStoredMusicItem, [string, string | number]>;
    /** Normalized `sheet_music` relation. */
    sheetMusic!: Table<ISheetMusicRelation, [string | number, string, string | number]>;
    localMusicStore!: Table<IMusic.IMusicItem & {
        $$localPath: string;
    }, [string, string | number]>;

    constructor() {
        super("musicSheetDB");
        this.version(1.1).stores({
            sheets: "&id, title, artist, createAt, $$sortIndex",
            musicStore: "[platform+id], title, artist, album",
            localMusicStore: "[platform+id], title, artist, album, $$localPath",
        });

        this.version(2).stores({
            sheets: "&id, title, artist, createAt, $$sortIndex",
            musicStore: "[platform+id], title, artist, album",
            sheetMusic:
                "[sheetId+platform+musicId], sheetId, [sheetId+position], [platform+musicId]",
            localMusicStore: "[platform+id], title, artist, album, $$localPath",
        }).upgrade(async (transaction) => {
            const sheetTable = transaction.table<IMusic.IDBMusicSheetItem, string>(
                "sheets",
            );
            const relationTable = transaction.table<
                ISheetMusicRelation,
                [string | number, string, string | number]
            >("sheetMusic");
            const sheets = await sheetTable.toArray();
            const relations: ISheetMusicRelation[] = [];
            const normalizedSheets = sheets.map((sheet) => {
                (sheet.musicList ?? []).forEach((musicItem, position) => {
                    relations.push({
                        sheetId: sheet.id,
                        platform: musicItem.platform,
                        musicId: musicItem.id,
                        position,
                        addedAt: Number(musicItem.$$addedAt ?? sheet.createAt ?? 0),
                        batchIndex: Number(musicItem.$$batchIndex ?? position),
                    });
                });

                const metadata = { ...sheet };
                delete metadata.musicList;
                return metadata;
            });

            if (relations.length) {
                await relationTable.bulkPut(relations);
            }
            if (normalizedSheets.length) {
                await sheetTable.bulkPut(normalizedSheets);
            }
        });
        // Optional importSources metadata; legacy sheets intentionally remain unbound.
        this.version(3).stores({
            sheets: "&id, title, artist, createAt, $$sortIndex",
            musicStore: "[platform+id], title, artist, album",
            sheetMusic:
                "[sheetId+platform+musicId], sheetId, [sheetId+position], [platform+musicId]",
            localMusicStore: "[platform+id], title, artist, album, $$localPath",
        });
        this.version(4).stores({
            sheets: "&id, title, artist, createAt, $$sortIndex",
            musicStore: "[platform+id], title, artist, album",
            sheetMusic:
                "[sheetId+platform+musicId], sheetId, [sheetId+position], [platform+musicId]",
            localMusicStore: "[platform+id], title, artist, album, $$localPath",
        }).upgrade(async (transaction) => {
            await transaction.table<ISheetMusicRelation>("sheetMusic").toCollection().modify((relation) => {
                // No historical evidence of provenance: retain rather than infer ownership.
                relation.manual ??= true;
                relation.sourceKeys ??= [];
            });
        });

    }
}

const musicSheetDB = new MusicSheetDB();
export default musicSheetDB;
