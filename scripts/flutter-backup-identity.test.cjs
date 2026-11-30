const assert = require("node:assert/strict");
require("ts-node/register/transpile-only");
require("./register-test-aliases.cjs");
require("fake-indexeddb/auto");
const codec = require("../src/renderer/core/backup-resume/format.ts");
const { isSameMedia, getMediaPrimaryKey } = require("../src/common/media-util.ts");
const { localPluginName } = require("../src/common/constant.ts");
const { diffSyncRelations } = require("../src/renderer/core/music-sheet/sync-diff.ts");
const { planImportedSheetSync } = require("../src/renderer/core/music-sheet/import-sync.ts");
const { PluginIdentityMapper } = require("../src/renderer/core/plugin-migration/model.ts");
const db = require("../src/renderer/core/music-sheet/database.ts").default;
function mock(file, exports) {
    const filename = require.resolve(file);
    require.cache[filename] = { id: filename, filename, loaded: true, exports };
}
mock("../src/shared/app-config/renderer.ts", { __esModule: true, default: { getConfig() {} } });
mock("../src/renderer/utils/user-perference.ts", {
    getUserPreferenceIDB: async () => [], getUserPreferenceIDBChecked: async () => [], setUserPreferenceIDB: async () => {},
});
mock("../src/renderer/utils/optimize-artwork-data-url.ts", { shouldOptimizeArtworkDataUrl: () => false });
const repository = require("../src/renderer/core/music-sheet/repository.ts");

// Real Flutter backup.rs/entity_snapshot.rs contract: canonical V5 roots,
// opaque provider payloads, safe integer IDs, legacy V2-only string migration.
const opaque = { platform: "business-owner", providerId: "opaque", nested: { id: null } };
const source = { providerId: "retired", input: "remote-sheet", extra: opaque };
const sourceKey = JSON.stringify([source.providerId, source.input]);
const canonicalTracks = [7, "7"].map((id) => ({ providerId: "retired", kind: "music", id, title: "音乐", extra: opaque }));
const sheet = { ownerId: "baka", id: 42, title: "收藏", extra: opaque, musicList: canonicalTracks,
    importSources: [source], importOwnership: canonicalTracks.map(({ providerId, kind, id }) => ({
        providerId, kind, id, manual: false, sourceKeys: [sourceKey],
    })),
};
const payload = { schema: codec.BACKUP_SCHEMA, version: 5, createdAt: 1234,
    data: { musicSheets: [sheet], plugins: [{ srcUrl: "https://example.test/plugin.js", version: "1.2.3" }] },
};
const parsed = codec.parseBackupDocument(payload);
assert.deepEqual(parsed.plugins, payload.data.plugins);
assert.deepEqual(parsed.musicSheets[0].musicList.map((track) => track.id), [7, "7"]);
assert.equal(parsed.musicSheets[0].id, 42);
assert.equal(isSameMedia(...parsed.musicSheets[0].musicList), false);
assert.notEqual(...parsed.musicSheets[0].musicList.map(getMediaPrimaryKey));
assert.deepEqual(JSON.parse(codec.createBackupPayload(parsed.musicSheets, 1234, parsed.plugins)), payload);
assert.deepEqual(parsed.musicSheets[0].extra, opaque);

const legacy = (version) => ({ schema: codec.BACKUP_SCHEMA, version, data: { musicSheets: [{
    id: "list", platform: "legacy", musicList: ["7", "007", "-7"].map((id) => ({ id, platform: "retired", extra: opaque })),
}] } });
for (const version of [2, 3, 4]) {
    assert.deepEqual(codec.parseBackupPayload(legacy(version))[0].musicList.map((track) => track.id),
        version === 2 ? [7, "007", -7] : ["7", "007", "-7"]);
}
assert.equal(codec.parseBackupPayload({ musicSheets: [{ id: "v1", musicList: [] }] })[0].platform, localPluginName);
assert.equal(codec.parseBackupPayload({ musicSheets: [{ id: "v1", platform: 123, musicList: [] }] })[0].platform, "123");
assert.equal(codec.parseBackupPayload({ ...payload, data: { musicSheets: [{ ...sheet, importOwnership: [], musicList: [
    { ...canonicalTracks[0], id: "x".repeat(2048) },
] }] } })[0].musicList[0].id.length, 2048);
for (const bad of [
    { ...canonicalTracks[0], platform: "retired" },
    { ...canonicalTracks[0], kind: "album" },
    { ...canonicalTracks[0], id: 1.5 },
    { ...canonicalTracks[0], id: Number.MAX_SAFE_INTEGER + 1 },
    { ...canonicalTracks[0], id: null },
]) {
    assert.throws(() => codec.parseBackupPayload({ ...payload, data: { musicSheets: [{ ...sheet, musicList: [bad] }] } }));
}
assert.throws(() => codec.parseBackupPayload({ ...payload, version: 6 }));
assert.throws(() => codec.parseBackupPayload({ ...legacy(4), data: { musicSheets: [{ id: "x", platform: "a", ownerId: "b" }] } }));
assert.throws(() => codec.createBackupPayload([{ ...parsed.musicSheets[0], musicList: [] }]), /missing track/);
assert.deepEqual(codec.parseBackupDocument({ ...payload, data: { ...payload.data, plugins: [
    { srcUrl: "file:///tmp/plugin", version: "1" }, { srcUrl: "https://example.test/valid" },
] } }).plugins, [{ srcUrl: "https://example.test/valid", version: "0.0.0" }]);

async function main() {
    const restored = parsed.musicSheets[0];
    const plan = planImportedSheetSync(restored.musicList, restored.importOwnership, restored.importSources,
        [{ source: restored.importSources[0], musicList: restored.musicList }]);
    assert.equal(plan.total, 2);
    const diff = diffSyncRelations(42, [], plan.musicList, plan.importOwnership);
    assert.equal(diff.inserted.length, 2);
    await db.sheetMusic.bulkPut(diff.inserted);
    const rows = await db.sheetMusic.toArray();
    assert.equal(rows.length, 2);
    const unchanged = diffSyncRelations(42, rows, plan.musicList, plan.importOwnership);
    assert.deepEqual(unchanged, { inserted: [], updated: [], deleted: [] });
    const mapper = new PluginIdentityMapper({ retired: "org.example.provider" });
    const migrated = mapper.collection(restored);
    assert.equal(migrated.musicList[0].providerId, "org.example.provider");
    assert.equal(migrated.importOwnership[0].providerId, "org.example.provider");
    assert.equal(mapper.relation(rows[0]).providerId, "org.example.provider");
    assert.equal(migrated.musicList.length, 2);
    assert.deepEqual(migrated.musicList[0].extra, opaque);
    assert.equal(codec.parseBackupPayload(codec.createBackupPayload([migrated]))[0].musicList.length, 2);
    await db.sheetMusic.clear();
    await db.musicStore.put({ platform: "retired", id: 7, title: "Preexisting legacy row", $$ref: 1 });
    await repository.queryAllSheets();
    await db.sheetMusic.put({ sheetId: "favorite", platform: "retired", musicId: 7,
        position: 0, addedAt: 1, batchIndex: 0, manual: true, sourceKeys: [],
    });
    await repository.restoreSheetDetails(parsed.musicSheets, false);
    const stored = repository.getAllSheets().find((item) => item.id !== "favorite");
    const detail = await repository.getSheetItemDetail(stored.id);
    assert.equal(detail.ownerId, "baka", "remote owner metadata survives an application-owned collection restore");
    assert.equal(detail.musicList.length, 2, "real repository restore retains both scalar ID types");
    assert.equal((await db.musicStore.get(["retired", 7])).providerId, "retired",
        "restoring into an existing legacy row upgrades its canonical identity without losing references");
    assert.equal((await db.musicStore.get(["retired", 7])).$$ref, 2);
    const favoriteBeforeOverwrite = await repository.getSheetItemDetail("favorite");
    assert.equal(favoriteBeforeOverwrite.importOwnership[0].id, 7);
    assert.equal(codec.parseBackupPayload(codec.createBackupPayload([favoriteBeforeOverwrite]))[0].musicList.length, 1);
    const exported = JSON.parse(codec.createBackupPayload([detail], 1234, parsed.plugins));
    assert.equal(exported.data.musicSheets[0].ownerId, "baka");
    assert.deepEqual(exported.data.musicSheets[0].musicList.map((track) => track.id).sort(), [7, "7"].sort());
    assert.equal(exported.data.musicSheets[0].importOwnership.length, 2);
    assert.equal(codec.parseBackupPayload(exported)[0].musicList.length, 2);
    // Favorite IDs match Flutter and restore into the existing default collection.
    await repository.restoreSheetDetails([{ ...parsed.musicSheets[0], id: "favorite" }], true);
    assert.equal((await repository.getSheetItemDetail("favorite")).musicList.length, 2);
    await db.delete();
    console.log("Flutter backup and identity compatibility tests passed.");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
