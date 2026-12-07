import Dexie from "dexie";
import musicSheetDB from "../music-sheet/database";
import { type LibrarySnapshot, PluginIdentityMapper, remapLibrary } from "./model";

export async function migrateLibraryIdentities(
    mapper: PluginIdentityMapper,
    downloaded: IMedia.IMediaBase[],
    beforeWrite: (snapshot: LibrarySnapshot) => Promise<unknown>,
    onWrite: () => void,
) {
    await musicSheetDB.transaction("rw", musicSheetDB.tables, async () => {
        const [sheets, music, relations, localMusic] = await Promise.all([
            musicSheetDB.sheets.toArray(),
            musicSheetDB.musicStore.toArray(),
            musicSheetDB.sheetMusic.toArray(),
            musicSheetDB.localMusicStore.toArray(),
        ]);
        const before = { sheets, music, relations, localMusic };
        const after = remapLibrary(before, downloaded, mapper);
        // Snapshot persistence completes before the first entity or relation is changed.
        await Dexie.waitFor(beforeWrite(before));
        onWrite();
        await musicSheetDB.sheets.bulkPut(after.sheets);
        await musicSheetDB.musicStore.bulkPut(after.music);
        await musicSheetDB.sheetMusic.bulkPut(after.relations);
        await musicSheetDB.localMusicStore.bulkPut(after.localMusic);
        await musicSheetDB.musicStore.bulkDelete(music
            .filter((item) => mapper.plugin(item.platform) !== item.platform)
            .map((item) => [item.platform, item.id]));
        await musicSheetDB.sheetMusic.bulkDelete(relations
            .filter((relation) => mapper.plugin(relation.platform) !== relation.platform)
            .map((relation) => [relation.sheetId, relation.platform, relation.musicId]));
    });
}
