const assert = require("node:assert/strict");
require("fake-indexeddb/auto");
require("./register-test-aliases.cjs");

global.window = { addEventListener() {}, removeEventListener() {} };
global.document = { addEventListener() {}, visibilityState: "visible" };
const storage = new Map();
let failLocalKey;
global.localStorage = {
    getItem: (key) => storage.get(key) ?? null,
    setItem(key, value) {
        if (key === failLocalKey) throw new Error("injected localStorage failure");
        storage.set(key, String(value));
    },
    removeItem: (key) => storage.delete(key),
};

function mock(file, exports) {
    const filename = require.resolve(file);
    require.cache[filename] = { id: filename, filename, loaded: true, exports };
}
const config = {};
mock("../src/shared/app-config/renderer.ts", { __esModule: true, default: {
    getConfig: (key) => config[key],
    onConfigUpdate() {},
    async setConfig(patch) { Object.assign(config, patch); return true; },
} });
let invoke = async () => null;
let beginInstalledMigration = async () => { throw new Error("No installed migration fixture"); };
let completeInstalledMigration = async () => { throw new Error("No installed migration fixture"); };
mock("../src/shared/plugin-manager/renderer.ts", { __esModule: true, default: {
    onPluginsChanged() {},
    getPluginPrimaryKey: () => [],
    getMediaQualityKeys: () => ["320k"],
    filterMediaQualityOrder: (_item, order) => order,
    getSortedSupportedPlugin: () => [],
    invoke: (...args) => invoke(...args),
    beginInstalledMigration: (...args) => beginInstalledMigration(...args),
    completeInstalledMigration: (...args) => completeInstalledMigration(...args),
} });
mock("../src/shared/logger/renderer.ts", { __esModule: true, default: {
    logError() {}, logInfo() {}, log() {},
} });
const fsUtil = {};
mock("../src/shared/utils/renderer.ts", { fsUtil });
mock("../src/shared/global-context/renderer.ts", { getGlobalContext: () => ({}) });
mock("../src/shared/i18n/renderer.ts", { i18n: { t: (key) => key } });
mock("../src/shared/node-runtime/renderer.ts", { __esModule: true, default: {
    async abortDownload() {},
} });
mock("../src/shared/native-playback/renderer.ts", { __esModule: true, default: {} });
let resolveSource = async () => null;
mock("../src/renderer/core/source-fallback.ts", { resolveMediaSourceWithFallback: (...args) => resolveSource(...args) });

const { PlayerState, localPluginName } = require("../src/common/constant.ts");
class AudioController {
    playerState = PlayerState.Paused;
    hasSource = false;
    musicItem = null;
    pause() { this.playerState = PlayerState.Paused; }
    play() { this.playerState = PlayerState.Playing; }
}
for (const file of ["audio-controller", "dlna-audio-controller"]) {
    mock(`../src/renderer/core/track-player/controller/${file}.ts`, { __esModule: true, default: AudioController });
}

const Dexie = require("dexie").default;
const musicDB = require("../src/renderer/core/music-sheet/database.ts").default;
const statsDB = require("../src/renderer/core/listening-statistics/database.ts");
const statistics = require("../src/renderer/core/listening-statistics/index.ts");
const preferences = require("../src/renderer/utils/user-perference.ts");
const player = require("../src/renderer/core/track-player/index.ts").default;
const playerStores = require("../src/renderer/core/track-player/store.ts").default;
const downloader = require("../src/renderer/core/downloader/index.ts").default;
const downloaded = require("../src/renderer/core/downloader/downloaded-sheet.ts");
const repository = require("../src/renderer/core/music-sheet/repository.ts");
const lyricLinks = require("../src/renderer/core/link-lyric/index.ts");
const { getMediaPrimaryKey } = require("../src/common/media-util.ts");
const prefetch = require("../src/renderer/core/track-player/plugin-media.ts");
const { migratePluginData, releaseSuspendedPluginMigrationForRemoval } = require("../src/renderer/core/plugin-migration/index.ts");
const { migrateInstalledPluginData, isInstalledMigrationTarget } = require("../src/renderer/core/plugin-migration/installed.ts");
const { PluginIdentityMapper } = require("../src/renderer/core/plugin-migration/model.ts");
const { migrateLibraryIdentities } = require("../src/renderer/core/plugin-migration/persistence.ts");
const { pluginMigrationDB } = require("../src/renderer/core/plugin-migration/backup.ts");
const target = "fixture.provider";

function track(platform, id, extra = {}) {
    return { platform, id, title: `Song ${id}`, artist: "Artist", ...extra };
}
function relation(sheetId, platform, musicId, position, extra = {}) {
    return { sheetId, platform, musicId, position, addedAt: 100 + position, batchIndex: position, ...extra };
}

async function fixture(old) {
    storage.clear();
    const num = track(old, 42, {
        $$ref: 2,
        $pluginDelegateId: old,
        hash: old,
        opaque: { platform: old, id: "provider-owned" },
        // These names are application-owned on collections only, not on track payloads.
        musicList: [{ platform: old, id: "opaque-provider-track-payload" }],
        $: {
            associatedLrc: track(old, 9),
            downloadData: { path: "D:/music/song.flac", quality: "flac", completedAt: 9876 },
        },
    });
    const string = track(old, "42", { $$ref: 1 });
    const destination = track(target, 42, { title: "Destination title", $$ref: 1 });
    const local = track(localPluginName, "D:/music/local.flac", {
        $$ref: 1,
        $$localPath: "D:/music/local.flac",
        $: { associatedLrc: track(old, 9) },
    });
    await musicDB.transaction("rw", musicDB.tables, async () => {
        for (const table of musicDB.tables) await table.clear();
        await musicDB.sheets.bulkPut([
            { id: "favorite", platform: localPluginName, title: "My favorites" },
            { id: "playlist", platform: localPluginName, title: "Keep playlist title", importSources: [
                { pluginHash: old, platform: old, input: "original-input" },
            ] },
        ]);
        await musicDB.musicStore.bulkPut([num, string, destination, local]);
        await musicDB.localMusicStore.put(local);
        await musicDB.sheetMusic.bulkPut([
            relation("favorite", old, 42, 3, { manual: false, sourceKeys: [JSON.stringify([old, "original-input"])] }),
            relation("favorite", target, 42, 8, { manual: true, sourceKeys: [JSON.stringify([target, "second-input"])] }),
            relation("favorite", old, "42", 4, { manual: true }),
            relation("playlist", old, 42, 2, { manual: false, sourceKeys: [JSON.stringify([old, "original-input"])] }),
            relation("playlist", localPluginName, local.id, 5, { manual: true }),
        ]);
    });
    await preferences.setUserPreferenceIDB("downloadedList", [num, destination].map(({ platform, id }) => ({ platform, id })));
    await preferences.setUserPreferenceIDB("starredMusicSheets", [
        { platform: old, id: "collection", title: "Starred collection", musicList: [num, string],
            importSources: [{ pluginHash: old, platform: old, input: "collection-input" }],
            importOwnership: [{ platform: old, id: 42, manual: false, sourceKeys: [JSON.stringify([old, "collection-input"])] }] },
        { platform: target, id: "collection", title: "Target collection", musicList: [destination] },
    ]);
    playerStores.currentMusicStore.setValue(num);
    playerStores.progressStore.setValue({ currentTime: 37, duration: 180 });
    player.setMusicQueue([num, destination, string, local]);
    // Await the queue's established asynchronous persistence before test injection.
    await preferences.getUserPreferenceIDBChecked("playList");
    preferences.setUserPreferenceChecked("currentMusic", num);
    preferences.setUserPreferenceChecked("lyricOffset", { [getMediaPrimaryKey(track(old, 9))]: -1.5 });
    preferences.setUserPreferenceChecked("playByIdPluginHash", old);
    preferences.setUserPreferenceChecked("importMusicSheetPluginHash", old);
    config["playMusic.sourcePriority"] = [old, target, "unrelated.provider"];
    config["download.sourcePriority"] = [old];
    await statsDB.replaceListeningStatisticsState({
        version: 3,
        entries: {
            [getMediaPrimaryKey(num)]: { musicItem: num, playCount: 3, firstPlayedAt: 50, lastPlayedAt: 150 },
            [getMediaPrimaryKey(destination)]: { musicItem: destination, playCount: 4, firstPlayedAt: 100, lastPlayedAt: 200 },
        },
        recentKeys: [getMediaPrimaryKey(num), getMediaPrimaryKey(destination)],
        totalPlays: 7,
        totalListeningSeconds: 65,
    });
    await statistics.setupListeningStatistics();
    await downloaded.setupDownloadedMusicList();
    await repository.reloadLibraryAfterMigration();
    await lyricLinks.getLinkedLyric(local);
    prefetch.cachePrefetchedMediaSource(num, "320k", { url: "https://example.test/music.mp3" });
    return { num, string, destination, local };
}

async function assertMigrated(old, original) {
    assert.equal(await musicDB.musicStore.get([old, 42]), undefined);
    const numeric = await musicDB.musicStore.get([target, 42]);
    const string = await musicDB.musicStore.get([target, "42"]);
    assert.equal(numeric.id, 42);
    assert.equal(string.id, "42");
    assert.equal(numeric.$$ref, 3, "two distinct sheet memberships plus one completed download");
    assert.equal(numeric.title, "Destination title");
    assert.equal(numeric.$.downloadData.path, "D:/music/song.flac");
    assert.equal(numeric.$.downloadData.completedAt, 9876);
    assert.equal(numeric.$.associatedLrc.platform, target);
    assert.equal(numeric.$pluginDelegateId, target);
    assert.equal(numeric.hash, old, "song hash is an opaque business identifier");
    assert.deepEqual(numeric.opaque, original.num.opaque);
    assert.deepEqual(numeric.musicList, original.num.musicList);
    const favorites = await musicDB.sheetMusic.where("sheetId").equals("favorite").toArray();
    assert.equal(favorites.length, 2);
    const membership = favorites.find((entry) => entry.musicId === 42);
    assert.equal(membership.position, 3);
    assert.equal(membership.batchIndex, 3);
    assert.equal(membership.manual, true);
    assert.deepEqual(new Set(membership.sourceKeys), new Set([
        JSON.stringify([target, "original-input"]), JSON.stringify([target, "second-input"]),
    ]));
    const sheet = await musicDB.sheets.get("playlist");
    assert.equal(sheet.title, "Keep playlist title");
    assert.equal(sheet.platform, localPluginName);
    assert.deepEqual(sheet.importSources, [{ pluginHash: target, platform: target, providerId: target, input: "original-input" }]);
    const local = await musicDB.localMusicStore.get([localPluginName, original.local.id]);
    assert.equal(local.$$localPath, original.local.$$localPath);
    assert.equal(local.$.associatedLrc.platform, target);
    assert.equal((await lyricLinks.getLinkedLyric(local)).platform, target, "cached lyric associations must refresh");
    const starred = await preferences.getUserPreferenceIDBChecked("starredMusicSheets");
    assert.equal(starred.length, 1);
    assert.equal(starred[0].platform, target);
    assert.equal(starred[0].musicList.length, 2);
    assert.equal(starred[0].importOwnership[0].platform, target);
    assert.deepEqual(starred[0].importOwnership[0].sourceKeys, [JSON.stringify([target, "collection-input"])]);
    assert.deepEqual(await preferences.getUserPreferenceIDBChecked("downloadedList"), [{ platform: target, providerId: target, kind: "music", id: 42 }]);
    assert.equal(downloaded.isDownloaded(original.num), false);
    assert.equal(downloaded.isDownloaded(numeric), true);
    assert.equal(repository.isFavoriteMusic(numeric), true);
    assert.equal(repository.isFavoriteMusic(original.num), false);
    assert.equal(player.currentMusic.platform, target);
    assert.equal(player.musicQueue.length, 3);
    assert.equal(player.musicQueue[1].id, "42");
    assert.equal(player.findMusicIndex(numeric), 0);
    assert.equal(player.findMusicIndex(string), 1);
    assert.equal(player.progress.currentTime, 37);
    assert.equal(preferences.getUserPreferenceChecked("currentMusic").platform, target);
    assert.deepEqual(preferences.getUserPreferenceChecked("lyricOffset"), { [JSON.stringify([target, 9])]: -1.5 });
    assert.equal(preferences.getUserPreferenceChecked("playByIdPluginHash"), target);
    assert.equal(preferences.getUserPreferenceChecked("importMusicSheetPluginHash"), target);
    assert.deepEqual(config["playMusic.sourcePriority"], [target, "unrelated.provider"]);
    assert.equal(prefetch.getPrefetchedMediaSource(original.num, ["320k"]), null);
    const state = await statsDB.readListeningStatisticsState();
    assert.equal(Object.keys(state.entries).length, 1);
    assert.equal(state.entries[getMediaPrimaryKey(numeric)].playCount, 7);
    assert.equal(state.entries[getMediaPrimaryKey(numeric)].firstPlayedAt, 50);
    assert.equal(state.entries[getMediaPrimaryKey(numeric)].lastPlayedAt, 200);
    assert.equal(state.totalPlays, 7);
    assert.equal(state.totalListeningSeconds, 65);
    assert.deepEqual(state.recentKeys, [getMediaPrimaryKey(numeric)]);
}

async function testSuccessfulMigrationAndStaleRequests() {
    const old = "retired-success";
    const original = await fixture(old);
    const mediaRequest = player.beginMediaLoad();
    const lyricRequest = player.beginLyricLoad();
    let resolveEntity;
    invoke = async (_plugin, capability) => capability === "entities.get"
        ? new Promise((resolve) => { resolveEntity = resolve; }) : null;
    const stalePlay = player.playMusicByPluginId({ platform: old }, "late-song");
    await migratePluginData({ [old]: target });
    resolveEntity(track(old, "late-song"));
    await stalePlay;
    invoke = async () => null;
    assert.equal(mediaRequest.signal.aborted, true);
    assert.equal(lyricRequest.signal.aborted, true);
    await assertMigrated(old, original);
    await migratePluginData({ [old]: target });
    await assertMigrated(old, original);
    const backups = await pluginMigrationDB.backups.toArray();
    assert.ok(backups.some((row) => row.stage === "library" && row.before.music.some((item) => item.platform === old)),
        "recoverable source records must remain in a durable backup");
}

async function testCrossDatabaseFailureAndRetry() {
    const old = "retired-idb-failure";
    const original = await fixture(old);
    const upDB = Dexie.connections.find((connection) => connection.name === "userPerferenceDB");
    const fail = () => { throw new Error("injected preference failure"); };
    upDB.table("perference").hook("updating", fail);
    await assert.rejects(migratePluginData({ [old]: target }), /injected preference failure/);
    upDB.table("perference").hook("updating").unsubscribe(fail);
    assert.equal(await musicDB.musicStore.get([old, 42]), undefined, "first store committed before the later failure");
    assert.equal((await preferences.getUserPreferenceIDBChecked("playList"))[0].platform, old,
        "failed preference transaction leaves its original rows intact");
    await assert.rejects(downloader.startDownload(track(old, "blocked")), /plugin_migration_busy/);
    await assert.rejects(migratePluginData({ [old]: "different.provider" }), /plugin_migration_busy/);
    await migratePluginData({ [old]: target });
    await assertMigrated(old, original);
}

async function testRetryAfterStatisticsCommitted() {
    const old = "retired-local-failure";
    const original = await fixture(old);
    failLocalKey = "currentMusic";
    await assert.rejects(migratePluginData({ [old]: target }), /injected localStorage failure/);
    failLocalKey = undefined;
    const committed = await statsDB.readListeningStatisticsState();
    assert.equal(committed.entries[JSON.stringify([target, 42])].playCount, 7);
    await migratePluginData({ [old]: target });
    await assertMigrated(old, original);
    assert.equal(statistics.getPlayCount(track(target, 42)), 7);
}

async function testStatisticsTransactionFailure() {
    const old = "retired-statistics-failure";
    const original = await fixture(old);
    const fail = () => { throw new Error("injected statistics failure"); };
    statsDB.default.entries.hook("creating", fail);
    await assert.rejects(migratePluginData({ [old]: target }), /injected statistics failure/);
    statsDB.default.entries.hook("creating").unsubscribe(fail);
    const persisted = await statsDB.readListeningStatisticsState();
    assert.equal(persisted.entries[`${old}@42`].playCount, 3, "failed transaction must preserve source counts");
    assert.equal(statistics.getPlayCount(track(target, 42)), 7, "merged live state is retained for retry");
    await migratePluginData({ [old]: target });
    await assertMigrated(old, original);
}

async function testHashOnlyOwnerMigration() {
    const originalOwner = "retired-hash-base";
    await fixture(originalOwner);
    await migratePluginData({ [originalOwner]: target });
    const hash = "legacy-installation-hash";
    await musicDB.musicStore.update([target, 42], { $pluginDelegateHash: hash });
    await musicDB.sheets.update("playlist", { importSources: [
        { pluginHash: hash, platform: target, input: "same-platform-input" },
    ] });
    const before = await musicDB.musicStore.toCollection().primaryKeys();
    await migratePluginData({ [hash]: target });
    assert.deepEqual(await musicDB.musicStore.toCollection().primaryKeys(), before,
        "an installation-only alias must not move entity identities");
    assert.equal((await musicDB.musicStore.get([target, 42])).$pluginDelegateHash, target);
    assert.deepEqual((await musicDB.sheets.get("playlist")).importSources, [
        { pluginHash: target, platform: target, providerId: target, input: "same-platform-input" },
    ]);
}

async function testDeferredDownloadRemovalGuard() {
    const old = "retired-removal-race";
    const { num } = await fixture(old);
    let started;
    const deletionStarted = new Promise((resolve) => { started = resolve; });
    let finishDeletion;
    fsUtil.rimraf = () => {
        started();
        return new Promise((resolve) => { finishDeletion = resolve; });
    };
    const removing = downloaded.removeDownloadedMusic(num, true);
    await deletionStarted;
    await assert.rejects(migratePluginData({ [old]: target }), /plugin_migration_busy/);
    assert.ok(await musicDB.musicStore.get([old, 42]), "migration must not commit while a deletion holds an old snapshot");
    finishDeletion(true);
    assert.equal((await removing)[0], true);
    await preferences.getUserPreferenceIDBChecked("downloadedList");
    await migratePluginData({ [old]: target });
    assert.equal(await musicDB.musicStore.get([old, 42]), undefined);
    assert.equal((await musicDB.musicStore.get([target, 42])).$.downloadData, undefined,
        "completed removal must not resurrect a source row or deleted file reference");
    delete fsUtil.rimraf;
}

async function testCollisionAndTransactionRollback() {
    const old = "retired-conflict";
    await fixture(old);
    const original = await musicDB.musicStore.toArray();
    await musicDB.musicStore.update([target, 42], { $: { downloadData: { path: "D:/other.flac", quality: "flac" } } });
    await assert.rejects(migratePluginData({ [old]: target }), /plugin_migration_collision/);
    assert.ok(await musicDB.musicStore.get([old, 42]));
    assert.ok(await musicDB.sheetMusic.get(["favorite", old, 42]));
    await musicDB.musicStore.bulkPut(original);
    const fail = () => { throw new Error("injected music write failure"); };
    musicDB.musicStore.hook("updating", fail);
    await assert.rejects(migrateLibraryIdentities(new PluginIdentityMapper({ [old]: target }), [], async () => {}, () => {}),
        /injected music write failure/);
    musicDB.musicStore.hook("updating").unsubscribe(fail);
    assert.deepEqual(await musicDB.musicStore.toArray(), original);
    assert.equal((await musicDB.sheets.get("playlist")).importSources[0].platform, old);
}

async function testBusyDownloadAndAmbiguousLegacyOffsets() {
    const old = "retired-busy";
    await fixture(old);
    const item = track(old, "unfinished");
    let finishSource;
    resolveSource = () => new Promise((resolve) => { finishSource = resolve; });
    await downloader.startDownload(item);
    await assert.rejects(migratePluginData({ [old]: target }), /plugin_migration_busy/);
    assert.ok(await musicDB.musicStore.get([old, 42]));
    await downloader.removeTask(item);
    finishSource(null);
    resolveSource = async () => null;
    const mapper = new PluginIdentityMapper({ [old]: target });
    mapper.media(track(old, 42));
    mapper.media(track(old, "42"));
    assert.throws(() => mapper.offsets({ [`${old}@42`]: 1 }), /plugin_migration_collision/);
    assert.throws(() => new PluginIdentityMapper({ old: "middle", middle: target }), /plugin_migration_invalid_aliases/);
    assert.throws(() => new PluginIdentityMapper({ [localPluginName]: target }), /plugin_migration_invalid_aliases/);
}

async function testInstalledProviderMigration() {
    const old = "fixture.previous";
    const original = await fixture(old);
    const source = { id: old, kind: "provider", sourceId: "fixture.v1" };
    const destination = { id: target, kind: "provider", sourceId: "fixture.v1" };
    const alternate = { ...destination, id: "fixture.alternate" };
    let pinned;
    let beginCalls = 0;
    let completeCalls = 0;
    let failPin = false;
    let failComplete = false;
    let malformedTicket = false;
    beginInstalledMigration = async (id, targetId) => {
        beginCalls++;
        if (failPin) throw new Error("injected installed pin persistence failure");
        if (malformedTicket) return { id, targetId, aliases: { [id]: targetId, "unselected.provider": targetId } };
        if (pinned && pinned.targetId !== targetId) throw new Error("plugin_migration_busy");
        pinned = { id, targetId, aliases: { [id]: targetId } };
        return structuredClone(pinned);
    };
    completeInstalledMigration = async (id, targetId) => {
        completeCalls++;
        assert.equal(id, pinned.id);
        assert.equal(targetId, pinned.targetId);
        if (failComplete) throw new Error("injected installed completion failure");
        pinned = undefined;
    };
    const before = await musicDB.musicStore.toArray();
    for (const invalid of [source, { ...destination, sourceId: "foreign.v1" },
        { ...destination, kind: "resolver" }, { ...destination, sourceId: undefined }]) {
        assert.equal(isInstalledMigrationTarget(source, invalid), false);
        await assert.rejects(migrateInstalledPluginData(source, invalid), /plugin_migration_invalid_target/);
    }
    assert.equal(isInstalledMigrationTarget(source, destination, { disabled: true }), false);
    await assert.rejects(migrateInstalledPluginData(source, destination, { disabled: true }), /plugin_migration_invalid_target/);
    assert.equal(isInstalledMigrationTarget({ ...source, kind: "resolver" }, destination), false);
    assert.equal(beginCalls, 0, "invalid targets and canceled picker choices never create durable migration pins");
    assert.deepEqual(await musicDB.musicStore.toArray(), before);
    // A dismissed picker has no selected target and cannot start any mutation.
    await assert.rejects(migrateInstalledPluginData(source, undefined), /plugin_migration_invalid_target/);
    assert.equal(beginCalls, 0);
    malformedTicket = true;
    await assert.rejects(migrateInstalledPluginData(source, destination), /plugin_migration_invalid_aliases/);
    assert.deepEqual(await musicDB.musicStore.toArray(), before, "a ticket cannot migrate additional providers");
    assert.equal(completeCalls, 0);
    malformedTicket = false;
    assert.equal(isInstalledMigrationTarget(source, destination), true, "disabled donors remain eligible; only destination must be enabled");
    failPin = true;
    await assert.rejects(migrateInstalledPluginData(source, destination), /pin persistence failure/);
    assert.deepEqual(await musicDB.musicStore.toArray(), before, "failed durable pin cannot mutate saved music");
    failPin = false;
    failLocalKey = "currentMusic";
    await assert.rejects(migrateInstalledPluginData(source, destination), /injected localStorage failure/);
    failLocalKey = undefined;
    assert.equal(pinned.targetId, target);
    assert.equal(completeCalls, 0, "partial renderer migration cannot complete the main-owned ticket");
    await assert.rejects(migrateInstalledPluginData(source, alternate), /plugin_migration_busy/);
    failComplete = true;
    await assert.rejects(migrateInstalledPluginData(source, destination), /installed completion failure/);
    await assertMigrated(old, original);
    assert.equal(pinned.targetId, target, "completion failure retains destination for retry");
    failComplete = false;
    await migrateInstalledPluginData(source, destination);
    await assertMigrated(old, original);
    assert.equal(pinned, undefined);
    const numeric = await musicDB.musicStore.get([target, 42]);
    const string = await musicDB.musicStore.get([target, "42"]);
    assert.ok(numeric && string, "installed-to-installed moves preserve numeric and string identifiers separately");
}

async function testExplicitRemovalAfterPartialMigration() {
    const old = "retired-explicit-removal";
    await fixture(old);
    const preferenceDB = Dexie.connections.find((connection) => connection.name === "userPerferenceDB");
    const fail = () => {
        assert.equal(releaseSuspendedPluginMigrationForRemoval(target), false, "removal cannot release an actively writing migration");
        throw new Error("injected removal preference failure");
    };
    preferenceDB.table("perference").hook("updating", fail);
    await assert.rejects(migratePluginData({ [old]: target }), /injected removal preference failure/);
    preferenceDB.table("perference").hook("updating").unsubscribe(fail);
    const musicBeforeRemoval = await musicDB.musicStore.toArray();
    const preferencesBeforeRemoval = await preferences.getUserPreferenceIDBChecked("playList");
    const snapshotsBeforeRemoval = await pluginMigrationDB.backups.toArray();
    assert.ok(snapshotsBeforeRemoval.some((row) => row.stage === "library" && row.aliases[old] === target));
    assert.equal(await musicDB.musicStore.get([old, 42]), undefined, "library transaction already migrated its source entity");
    assert.equal(preferencesBeforeRemoval[0].platform, old, "failed preference transaction retains unmigrated records");
    assert.equal(releaseSuspendedPluginMigrationForRemoval("unrelated.provider"), false);
    assert.throws(() => player.beginPluginIdentityMigration(), /plugin_migration_busy/);
    const service = require("../src/renderer/core/music-sheet/service.ts");
    assert.throws(() => service.beginLibraryIdentityMigration(), /plugin_migration_busy/);
    const downloadModule = require("../src/renderer/core/downloader/index.ts");
    assert.throws(() => downloadModule.beginDownloadIdentityMigration(), /plugin_migration_busy/);
    // Main removal has now succeeded; the UI releases only this target's idle guards.
    assert.equal(releaseSuspendedPluginMigrationForRemoval(target), true);
    assert.equal(releaseSuspendedPluginMigrationForRemoval(target), false, "a completed removal release is idempotent");
    player.beginPluginIdentityMigration()();
    service.beginLibraryIdentityMigration()();
    downloadModule.beginDownloadIdentityMigration()();
    assert.deepEqual(await musicDB.musicStore.toArray(), musicBeforeRemoval, "removal release never rolls back or deletes library records");
    assert.deepEqual(await preferences.getUserPreferenceIDBChecked("playList"), preferencesBeforeRemoval);
    assert.deepEqual(await pluginMigrationDB.backups.toArray(), snapshotsBeforeRemoval, "before-state snapshots survive explicit removal");
}

(async () => {
    try {
        await testSuccessfulMigrationAndStaleRequests();
        await testCrossDatabaseFailureAndRetry();
        await testRetryAfterStatisticsCommitted();
        await testStatisticsTransactionFailure();
        await testHashOnlyOwnerMigration();
        await testDeferredDownloadRemovalGuard();
        await testCollisionAndTransactionRollback();
        await testBusyDownloadAndAmbiguousLegacyOffsets();
        await testInstalledProviderMigration();
        await testExplicitRemovalAfterPartialMigration();
        console.log("Plugin migration tests passed (IndexedDB transactions, retry failures, typed identities, live player/download guards).");
    } finally {
        for (const connection of [...Dexie.connections]) connection.close();
    }
})().catch((error) => { console.error(error); process.exitCode = 1; });
