const assert = require("node:assert/strict");
require("./register-test-aliases.cjs");

const { PluginIdentityMapper, remapLibrary } = require("../src/renderer/core/plugin-migration/model.ts");
const { localPluginName } = require("../src/common/constant.ts");
const { getMediaPrimaryKey } = require("../src/common/media-util.ts");
const old = "Historical provider";
const target = "fixture.provider";
const mapper = new PluginIdentityMapper({ [old]: target, "historical-hash": target });
const opaque = { providerId: old, platform: old, kind: "music", id: "payload" };

const input = { platform: old, id: 42, payload: opaque, musicList: [opaque], $: {
    associatedLrc: { platform: old, id: "lyric", payload: opaque },
} };
const mapped = mapper.media(input);
assert.equal(mapped.platform, target);
assert.equal(mapped.providerId, target);
assert.equal(mapped.kind, "music");
assert.equal(mapped.id, 42);
assert.equal(mapped.payload, opaque);
assert.equal(mapped.musicList, input.musicList, "provider payload is opaque at a media root");
assert.equal(mapped.$.associatedLrc.kind, "lyric");
assert.equal(mapped.$.associatedLrc.providerId, target);
assert.equal(input.platform, old, "migration never mutates the recovery snapshot");
for (const kind of ["music", "lyric", "album", "artist", "sheet", "chart"]) {
    assert.equal(mapper.media({ platform: old, id: 1, kind }).kind, kind);
}

const healed = mapper.media({ platform: target, id: "42" });
assert.equal(healed.providerId, target);
assert.equal(healed.kind, "music");
assert.deepEqual(mapper.media(healed), healed, "canonicalization is idempotent");
assert.equal(mapper.media({ platform: target, providerId: old, id: 1 }).providerId, target);
assert.notEqual(getMediaPrimaryKey(mapped), getMediaPrimaryKey(healed));
assert.deepEqual(mapper.media({ platform: "unrelated", id: 1 }), { platform: "unrelated", id: 1 });

const collection = mapper.collection({ platform: old, id: "remote", musicList: [input],
    importSources: [{ platform: old, pluginHash: "historical-hash", providerId: old, input: "url", payload: opaque }],
    importOwnership: [{ platform: old, id: 42, manual: false, sourceKeys: [JSON.stringify([old, "url"])] }],
});
assert.equal(collection.kind, "sheet");
assert.equal(collection.musicList[0].providerId, target);
assert.equal(collection.importSources[0].providerId, target);
assert.equal(collection.importSources[0].pluginHash, target);
assert.equal(collection.importSources[0].payload, opaque);
assert.equal(collection.importOwnership[0].providerId, target);
assert.deepEqual(collection.importOwnership[0].sourceKeys, [JSON.stringify([target, "url"])]);
assert.equal(mapper.collection({ platform: old, id: 1, $$favoriteType: "album" }).kind, "album");
const local = mapper.collection({ platform: localPluginName, id: "favorite", ownerId: old,
    musicList: [input],
}, true);
assert.equal(local.platform, localPluginName);
assert.equal(local.providerId, undefined);
assert.equal(local.ownerId, target);
assert.equal(local.musicList[0].providerId, target);

for (const id of [42, "42"]) {
    const relation = mapper.relation({ sheetId: "favorite", platform: old, musicId: id,
        position: 0, addedAt: 1, batchIndex: 0 });
    assert.equal(relation.providerId, target);
    assert.equal(relation.musicId, id);
}
const library = remapLibrary({ sheets: [], localMusic: [], relations: [], music: [
    { platform: old, id: 42 }, { platform: target, id: 42 }, { platform: old, id: "42" },
] }, [], mapper);
assert.equal(library.music.length, 2);
assert.ok(library.music.every((item) => item.providerId === target && item.kind === "music"));

for (const platform of [old, target]) {
    assert.throws(() => mapper.media({ platform, providerId: "other.provider", id: 1 }), /conflicting_identity/);
    assert.throws(() => mapper.relation({ platform, providerId: "other.provider", musicId: 1 }), /conflicting_identity/);
    assert.throws(() => mapper.collection({ platform: localPluginName, id: "local", importSources: [
        { platform, pluginHash: old, providerId: "other.provider", input: "url" },
    ] }, true), /conflicting_identity/);
}
assert.throws(() => mapper.media({ platform: old, id: NaN }), /conflicting_identity/);
assert.throws(() => mapper.media({ platform: old, id: 1, kind: "invalid" }), /conflicting_identity/);
console.log("Plugin migration canonical identity tests passed");
