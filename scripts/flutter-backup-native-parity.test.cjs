// Optional cross-runtime verification. Supply a built Flutter baka_ffi DLL path;
// this check is intentionally excluded from the portable aggregate test suite.
const assert = require("node:assert/strict");
const path = require("node:path");
require("ts-node/register/transpile-only");
require("./register-test-aliases.cjs");
const koffi = require("koffi");
const { createBackupPayload, parseBackupDocument } = require("../src/renderer/core/backup-resume/format.ts");
const libraryPath = process.argv[2];
if (!libraryPath) throw new Error("Usage: node scripts/flutter-backup-native-parity.test.cjs <baka_ffi.dll>");
const library = koffi.load(path.resolve(libraryPath));
const codec = library.func("void *baka_backup_codec(const char *request)");
const free = library.func("void baka_string_free(void *value)");
const lastError = library.func("void *baka_last_error()");
function invoke(request) {
    const output = codec(JSON.stringify(request));
    if (!output) {
        const error = lastError();
        if (!error) throw new Error("Flutter codec failed without an error");
        try { throw new Error(koffi.decode(error, "char", -1)); }
        finally { free(error); }
    }
    try { return JSON.parse(koffi.decode(output, "char", -1)); }
    finally { free(output); }
}

const opaque = { providerId: "opaque-business", platform: "opaque", nested: [{ id: null }] };
const tracks = [7, "7", "007", -7, "一首歌"].map((id) => ({ id, platform: "retired", title: "音乐🎵", extra: opaque }));
const input = [{ id: "favorite", platform: "baka", title: "收藏", extra: opaque, musicList: tracks,
    importSources: [{ platform: "retired", pluginHash: "retired", input: "opaque-link", extra: opaque }],
    importOwnership: tracks.map(({ platform, id }) => ({ platform, id, manual: false,
        sourceKeys: [JSON.stringify(["retired", "opaque-link"])],
    })),
}];
const plugins = [{ srcUrl: "https://example.test/plugin.js", version: "1.2.3" }];
const desktopExport = JSON.parse(createBackupPayload(input, 1234, plugins));
assert.equal(desktopExport.version, 5);
const flutterParsed = invoke({ op: "parse", payload: desktopExport });
assert.deepEqual(flutterParsed, desktopExport.data);
const flutterCreated = invoke({ op: "create", createdAt: 1234, ...flutterParsed });
assert.equal(flutterCreated.version, 5, "The built native codec must support canonical V5");
assert.deepEqual(flutterCreated, desktopExport);
const desktopParsed = parseBackupDocument(flutterCreated);
assert.deepEqual(desktopParsed.musicSheets[0].musicList.map((track) => track.id), tracks.map((track) => track.id));
assert.deepEqual(JSON.parse(createBackupPayload(desktopParsed.musicSheets, 1234, desktopParsed.plugins)), flutterCreated);

// Confirm both runtimes agree on explicit historical migrations and metadata.
for (const version of [2, 3, 4]) {
    const legacy = { schema: desktopExport.schema, version, data: { musicSheets: [{
        id: "sheet", platform: "retired", musicList: tracks,
    }], plugins } };
    const fromNative = invoke({ op: "parse", payload: legacy });
    const fromDesktop = parseBackupDocument(legacy);
    assert.deepEqual(JSON.parse(createBackupPayload(fromDesktop.musicSheets, 1234, fromDesktop.plugins)).data, fromNative);
}
const legacyRoot = { musicSheets: [{ id: "legacy-v1", musicList: tracks }], plugins };
const rootNative = invoke({ op: "parse", payload: legacyRoot });
const rootDesktop = parseBackupDocument(legacyRoot);
assert.deepEqual(JSON.parse(createBackupPayload(rootDesktop.musicSheets, 1234, rootDesktop.plugins)).data, rootNative);
for (const invalid of [
    { ...desktopExport, data: { musicSheets: [{ ...desktopExport.data.musicSheets[0], platform: "baka" }] } },
    { ...desktopExport, data: { musicSheets: [{ ...desktopExport.data.musicSheets[0], musicList: [{ providerId: "a", kind: "music", id: 1.5 }] }] } },
]) {
    assert.throws(() => invoke({ op: "parse", payload: invalid }));
    assert.throws(() => parseBackupDocument(invalid));
}
console.log(`Native Flutter V5 parity passed: ${path.resolve(libraryPath)} (V1–V5, typed IDs, provenance, plugins, opaque metadata, rejected invalid identities).`);
