const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
require("./register-test-aliases.cjs");
const LyricParser = require("../src/renderer/utils/lyric-parser.ts").default;

const { mapWithConcurrency } = require(
    "../src/common/concurrency-util.ts"
);
const {
    getLocalPathComparisonKey,
    normalizeLocalLyricText,
    normalizeLocalFilePath,
} = require("../src/common/file-util.ts");
const {
    MAX_LOCAL_ARTWORK_BYTES,
    createLocalArtworkDataUrl,
} = require("../src/common/local-artwork.ts");
const {
    BACKUP_SCHEMA,
    BACKUP_VERSION,
    MAX_BACKUP_BYTES,
    createBackupFileName,
    createBackupPayload,
    parseBackupPayload,
} = require("../src/renderer/core/backup-resume/format.ts");
const {
    MAX_BACKUP_TRANSFER_BYTES,
} = require("../src/shared/backup/common.ts");

function fixtureMusic(id) {
    return {
        id,
        platform: "fixture",
        title: `Track ${id}`,
    };
}

function fixtureSheet() {
    return {
        id: "sheet-fixture",
        platform: "fixture",
        title: "Fixture sheet",
        musicList: [fixtureMusic("one"), fixtureMusic("two")],
    };
}

function restoredSheet(sheet) {
    return { ...sheet, ownerId: sheet.platform,
        musicList: (sheet.musicList ?? []).map((track) => ({ ...track, providerId: track.platform, kind: "music" })),
    };
}

function testBackupFormat() {
    const serialized = createBackupPayload([fixtureSheet()], 1234);
    const envelope = JSON.parse(serialized);
    assert.equal(envelope.schema, BACKUP_SCHEMA);
    assert.equal(envelope.version, BACKUP_VERSION);
    assert.equal(envelope.createdAt, 1234);
    assert.deepEqual(parseBackupPayload(serialized), [restoredSheet(fixtureSheet())]);
    const untitledSheet = { ...fixtureSheet(), title: "" };
    assert.deepEqual(
        parseBackupPayload(createBackupPayload([untitledSheet], 1234)),
        [restoredSheet(untitledSheet)],
    );
    // Legacy DBs / module-load race: favorite sheet may have missing title.
    const missingTitleSheet = {
        id: "favorite",
        platform: "local",
        musicList: [fixtureMusic("fav-1")],
    };
    const missingTitlePayload = createBackupPayload([missingTitleSheet], 1234);
    assert.deepEqual(parseBackupPayload(missingTitlePayload), [restoredSheet({
        ...missingTitleSheet,
        title: "",
    })]);
    assert.equal(
        JSON.parse(missingTitlePayload).data.musicSheets[0].title,
        "",
    );
    assert.throws(
        () => createBackupPayload([{
            ...fixtureSheet(),
            title: 123,
        }]),
        /musicSheets\[0\]\.title/,
    );
    assert.equal(
        createBackupFileName(Date.UTC(2026, 6, 20, 12, 34, 56)),
        "BakaMusicBackup-2026-07-20T12-34-56Z.json",
    );
    assert.ok(MAX_BACKUP_BYTES >= 1024 * 1024);
    assert.equal(MAX_BACKUP_BYTES, MAX_BACKUP_TRANSFER_BYTES);
    assert.throws(
        () => parseBackupPayload(JSON.stringify({
            schema: BACKUP_SCHEMA,
            version: BACKUP_VERSION + 1,
            data: { musicSheets: [] },
        })),
        /schema or version/,
    );
    // A numeric plugin id must keep its JSON scalar type. QQ and other lyric
    // APIs use that type when selecting rich, word-timed lyric responses.
    const numericIdSheet = {
        id: "favorite",
        platform: "netease",
        title: "Favorites",
        musicList: [{
            id: 1234567890,
            platform: "netease",
            title: "Numeric id track",
        }],
    };
    const numericPayload = createBackupPayload([numericIdSheet], 1234);
    assert.equal(
        JSON.parse(numericPayload).data.musicSheets[0].musicList[0].id,
        1234567890,
    );
    assert.deepEqual(parseBackupPayload(numericPayload), [restoredSheet(numericIdSheet)]);

    // Flutter's explicit V1/V2 readers migrate only known legacy shapes.
    assert.deepEqual(
        parseBackupPayload(JSON.stringify({
            musicSheets: [fixtureSheet()],
        })),
        [restoredSheet(fixtureSheet())],
    );
    const version2Payload = JSON.stringify({
        schema: BACKUP_SCHEMA,
        version: 2,
        createdAt: 1234,
        data: {
            musicSheets: [{
                ...fixtureSheet(),
                musicList: [
                    fixtureMusic("1234567890"),
                    fixtureMusic("001234567890"),
                    fixtureMusic("track-id"),
                ],
            }],
        },
    });
    assert.deepEqual(
        parseBackupPayload(version2Payload)[0].musicList.map((track) => track.id),
        [1234567890, "001234567890", "track-id"],
    );

    // Version 3 preserves an intentionally string-valued numeric identifier.
    const stringNumericIdSheet = {
        ...fixtureSheet(),
        musicList: [fixtureMusic("1234567890")],
    };
    assert.deepEqual(
        parseBackupPayload(createBackupPayload([stringNumericIdSheet], 1234)),
        [restoredSheet(stringNumericIdSheet)],
    );

    // Unusable tracks are dropped so one bad row cannot block the whole backup.
    const mixedSheet = {
        id: "mixed",
        platform: "local",
        title: "Mixed",
        musicList: [
            { id: "ok", platform: "local", title: "Keep" },
            { id: "missing-platform", title: "Drop" },
            null,
            { platform: "local", title: "Drop missing id" },
        ],
    };
    const mixedPayload = createBackupPayload([mixedSheet], 1234);
    assert.deepEqual(
        JSON.parse(mixedPayload).data.musicSheets[0].musicList,
        [{ id: "ok", providerId: "local", kind: "music", title: "Keep" }],
    );
}

async function testConcurrencyLimit() {
    let active = 0;
    let maxActive = 0;
    const results = await mapWithConcurrency(
        [1, 2, 3, 4, 5, 6, 7],
        3,
        async (value) => {
            active++;
            maxActive = Math.max(maxActive, active);
            await new Promise((resolve) => setTimeout(resolve, 5));
            active--;
            return value * 2;
        },
    );
    assert.equal(maxActive, 3);
    assert.deepEqual(results, [2, 4, 6, 8, 10, 12, 14]);
}

async function testLocalArtworkIsBoundedBeforeRuntimeTransfer() {
    const sharp = require("sharp");
    const width = 320;
    const height = 320;
    const pixels = Buffer.alloc(width * height * 3);
    let seed = 0x12345678;
    for (let index = 0; index < pixels.length; index++) {
        seed ^= seed << 13;
        seed ^= seed >>> 17;
        seed ^= seed << 5;
        pixels[index] = seed & 0xff;
    }
    const original = await sharp(pixels, {
        raw: { width, height, channels: 3 },
    }).png().toBuffer();
    assert.ok(original.length > MAX_LOCAL_ARTWORK_BYTES);

    const artwork = await createLocalArtworkDataUrl({
        format: "image/png",
        data: original,
    });
    assert.match(artwork, /^data:image\/webp;base64,/);
    assert.ok(
        Buffer.from(artwork.split(",", 2)[1], "base64").length
            <= MAX_LOCAL_ARTWORK_BYTES,
    );

    assert.equal(
        await createLocalArtworkDataUrl({
            format: "image/png",
            data: Buffer.alloc(MAX_LOCAL_ARTWORK_BYTES + 1, 0xff),
        }),
        undefined,
    );
}

function testWindowsPathNormalization() {
    const normalized = normalizeLocalFilePath(
        path.join(process.cwd(), "fixture", "..", "fixture", "track.mp3"),
    );
    assert.equal(normalized, path.normalize(normalized));

    const comparisonKey = getLocalPathComparisonKey(normalized);
    if (process.platform === "win32") {
        // Windows paths are compared case-insensitively
        assert.equal(comparisonKey, normalized.toLocaleLowerCase("en-US"));
        assert.equal(
            comparisonKey,
            getLocalPathComparisonKey(normalized.toLocaleLowerCase("en-US")),
        );
        return;
    }

    // Case-sensitive platforms keep the resolved path case as identity
    assert.equal(comparisonKey, normalized);
}

function testLocalEmbeddedLyricsNormalization() {
    // TagLib exposes a single LYRICS/USLT string; normalization only cleans
    // newlines and empty payloads (no music-metadata SYLT candidate ranking).
    assert.equal(
        normalizeLocalLyricText("[00:01.230]First line\n[01:05.004]Second line"),
        "[00:01.230]First line\n[01:05.004]Second line",
    );
    assert.equal(
        normalizeLocalLyricText("Line one\\nLine two"),
        "Line one\nLine two",
    );
    assert.equal(normalizeLocalLyricText("   \n  "), undefined);
    assert.equal(normalizeLocalLyricText(null), undefined);

    const wordTimeline = normalizeLocalLyricText(
        "[00:31.824]认[00:32.075]得[00:32.374]一[00:33.000]",
    );
    const [parsedWordTimeline] = new LyricParser(wordTimeline).getLyricItems();
    assert.equal(parsedWordTimeline.lrc, "认得一");
    assert.equal(parsedWordTimeline.translation, undefined);

    const embeddedTtml = "<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><div>"
        + "<p begin=\"00:01.000\" end=\"00:02.000\">完整歌词</p>"
        + "</div></body></tt>";
    assert.equal(normalizeLocalLyricText(embeddedTtml), embeddedTtml);
}

function readSource(relativePath) {
    return fs.readFileSync(path.join(__dirname, "..", relativePath), "utf8");
}

function loadIsolatedModule(relativePath, mocks) {
    const ts = require("typescript");
    const filename = path.join(__dirname, "..", relativePath);
    const localRequire = require("node:module").createRequire(filename);
    const output = ts.transpileModule(readSource(relativePath), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, esModuleInterop: true, target: ts.ScriptTarget.ES2021 },
    }).outputText;
    const mod = { exports: {} };
    new Function("require", "module", "exports", output)(
        (id) => Object.hasOwn(mocks, id) ? mocks[id] : localRequire(id), mod, mod.exports,
    );
    return mod.exports;
}

async function testLocalFileTimeSorting() {
    let stat = { isFile: () => true, size: 123, birthtimeMs: 3000, mtimeMs: 9000 };
    let failTags = false;
    const parser = loadIsolatedModule("src/common/file-util.ts", {
        "fs/promises": { stat: async () => stat },
        "./taglib-native": { readTags: () => {
            if (failTags) throw new Error("No tags");
            return { title: "Fixture" };
        } },
    });
    const first = await parser.parseLocalMusicItem("first.mp3");
    assert.equal(first.$$addedAt, 3000);
    assert.equal(first.qualities["128k"].size, 123);
    failTags = true;
    stat = { ...stat, birthtimeMs: 1000 };
    const second = await parser.parseLocalMusicItem("second.mp3");
    assert.equal(second.$$addedAt, 1000, "tag failures retain file timestamps");
    stat = { ...stat, birthtimeMs: 0 };
    assert.equal((await parser.parseLocalMusicItem("fallback.mp3")).$$addedAt, 9000);
    stat = null;
    assert.equal((await parser.parseLocalMusicItem("missing.mp3")).$$addedAt, 0);

    // Exercise the same sort key used by MusicList, including persistence and IPC.
    const ts = require("typescript");
    const source = readSource("src/renderer/components/MusicList/index.tsx");
    const ast = ts.createSourceFile("list.tsx", source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const fn = ast.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === "getSortValue");
    const compiled = ts.transpileModule(fn.getText(ast), { compilerOptions: { target: ts.ScriptTarget.ES2021 } }).outputText;
    const { getInternalData } = require("../src/common/media-util.ts");
    const { timeStampSymbol, sortIndexSymbol } = require("../src/common/constant.ts");
    const getSortValue = new Function("getInternalData", "timeStampSymbol", "sortIndexSymbol", `${compiled}; return getSortValue;`)(getInternalData, timeStampSymbol, sortIndexSymbol);
    const items = structuredClone([first, second]);
    assert.deepEqual([...items].sort((a, b) => getSortValue(a, "addedTime") - getSortValue(b, "addedTime")).map(item => item.id), [second.id, first.id]);
    assert.deepEqual([...items].sort((a, b) => getSortValue(b, "addedTime") - getSortValue(a, "addedTime")).map(item => item.id), [first.id, second.id]);
}

async function testLocalFileTimeBackfill() {
    const dir = path.resolve("fixture-library");
    const legacy = { ...fixtureMusic("legacy"), localPath: path.join(dir, "legacy.mp3"), $$localPath: path.join(dir, "legacy.mp3") };
    const current = { ...fixtureMusic("current"), localPath: path.join(dir, "current.mp3"), $$localPath: path.join(dir, "current.mp3"), $$addedAt: 2000 };
    let persisted = [legacy, current];
    let stored = [];
    let scans = 0;
    let knownPaths;
    const worker = {
        onWatcherAdd() {}, onWatcherRemove() {}, closeWatcher() {},
        async scanDirectories(dirs, known) {
            scans++;
            assert.deepEqual(dirs, [dir]);
            assert.deepEqual(known, [current.$$localPath]);
            return { musicItems: [{ ...legacy, $$addedAt: 1000 }], removedFilePaths: [] };
        },
        async setupWatcher(_dirs, known) { knownPaths = known; },
    };
    const table = {
        async toArray() { return structuredClone(persisted); },
        async bulkPut(items) {
            persisted = persisted.map(item => items.find(next => next.id === item.id) ?? item);
        },
    };
    const local = loadIsolatedModule("src/renderer/core/local-music/index.ts", {
        "@shared/node-runtime/renderer": worker,
        "@shared/app-config/renderer": { getConfig: () => [dir] },
        "@shared/utils/renderer": { fsUtil: {} },
        "@/renderer/utils/user-preference": {},
        "@/renderer/utils/optimize-artwork-data-url": { shouldOptimizeArtworkDataUrl: () => false },
        "../music-sheet/database": { localMusicStore: table, transaction: async (_mode, _table, fn) => fn() },
        "./store": { getValue: () => stored, setValue: value => { stored = typeof value === "function" ? value(stored) : value; } },
    }).default;
    await local.setupLocalMusic();
    assert.equal(scans, 1);
    assert.equal(persisted[0].$$addedAt, 1000);
    assert.equal(stored[0].$$addedAt, 1000);
    assert.deepEqual(knownPaths, [legacy.$$localPath, current.$$localPath]);
    local.releaseLocalMusic();
    await local.setupLocalMusic();
    assert.equal(scans, 1, "completed backfill is not repeated on reopening");
    local.releaseLocalMusic();
}

function testArchitectureGuards() {
    const storeSource = readSource("src/common/store.ts");
    assert.match(storeSource, /useSyncExternalStore/);
    assert.match(storeSource, /useSelector/);

    const databaseSource = readSource(
        "src/renderer/core/music-sheet/database.ts"
    );
    assert.match(databaseSource, /sheetMusic/);
    assert.match(databaseSource, /\[sheetId\+platform\+musicId\]/);
    assert.match(databaseSource, /\.upgrade\(/);

    const repositorySource = readSource(
        "src/renderer/core/music-sheet/repository.ts"
    );
    assert.match(repositorySource, /restoreSheetDetails/);
    assert.match(repositorySource, /new Set\(/);
    assert.match(repositorySource, /musicSheetDB\.transaction/);

    const watcherSource = readSource("src/webworkers/local-file-watcher.ts");
    assert.doesNotMatch(watcherSource, /\._watched|_removeWatcher/);
    assert.match(watcherSource, /nextWatcher\.on\("change"/);
    assert.match(watcherSource, /LOCAL_METADATA_CONCURRENCY = 4/);

    const localMusicSource = readSource("src/renderer/core/local-music/index.ts");
    assert.match(
        localMusicSource,
        /scanDirectories\(selectedDirs, \[\]\)[\s\S]*?musicSheetDB\.transaction\([\s\S]*?localMusicStore\.clear\(\)/,
    );
    assert.match(
        localMusicSource,
        /trashLocalMusicFiles[\s\S]*?fsUtil\.trashFile\(filePath\)[\s\S]*?localMusicStore\.bulkDelete/,
    );

    const musicListSource = readSource("src/renderer/components/MusicList/index.tsx");
    assert.match(
        musicListSource,
        /delete_local_file[\s\S]*?showModal\("Reconfirm"[\s\S]*?trashLocalMusicFiles/,
    );

    const statisticsSource = readSource(
        "src/renderer/core/listening-statistics/index.ts"
    );
    assert.match(statisticsSource, /SAVE_DELAY_MS = 15_000/);
    assert.match(statisticsSource, /persistenceGeneration/);
    assert.match(statisticsSource, /dirtyEntryKeys/);
}

async function main() {
    testBackupFormat();
    await testConcurrencyLimit();
    await testLocalArtworkIsBoundedBeforeRuntimeTransfer();
    testWindowsPathNormalization();
    testLocalEmbeddedLyricsNormalization();
    await testLocalFileTimeSorting();
    await testLocalFileTimeBackfill();
    testArchitectureGuards();
    console.log("Phase 4 data architecture tests passed.");
}

main().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
