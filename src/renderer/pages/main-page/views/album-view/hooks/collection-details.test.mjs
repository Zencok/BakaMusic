import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const hooks = [
    ["album", "./useAlbumDetail.ts"],
    ["artist", "../../artist-view/hooks/useQueryArtist.ts"],
    ["sheet", "../../music-sheet-view/remote-sheet/hooks/usePluginSheetMusicList.ts"],
    ["chart", "../../toplist-detail-view/hooks/useTopListDetail.ts"],
];

function fixture(file) {
    const calls = [];
    let fetch;
    let identity;
    const error = "Collection request failed";
    const output = ts.transpileModule(readFileSync(new URL(file, import.meta.url), "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS },
    }).outputText;
    const exports = {};
    const manager = {
        isSupportFeatureMethod: () => true,
        invoke: async (delegate, capability, request) => {
            calls.push({ delegate, capability, request });
            return capability === "collections.get" ? request.entity : { items: [], nextCursor: null };
        },
    };
    vm.runInNewContext(output, {
        exports,
        require(name) {
            if (name.endsWith("plugin-manager/renderer")) return { __esModule: true, default: manager };
            if (name.endsWith("use-cursor-page")) return {
                __esModule: true,
                default: (_identity, request, entity) => {
                    identity = _identity;
                    fetch = request;
                    return [{ status: "error", error, entity, items: [] }, () => {}];
                },
            };
            if (name.endsWith("media-util")) return { getMediaPrimaryKey: (entity) => JSON.stringify([entity.platform, entity.id]) };
            if (name.endsWith("constant")) return { RequestStateCode: { FINISHED: "finished" } };
            throw new Error(`Unexpected module: ${name}`);
        },
    });
    return { hook: exports.default, calls, fetch: (cursor) => fetch(cursor), identity: () => identity, error };
}

test("remote sheets retain chart navigation and separate same-ID sheet continuation sessions", async () => {
    const f = fixture(hooks[2][1]);
    for (const id of [42, "42"]) {
        f.hook("example.provider", id);
        const sheetIdentity = f.identity();
        for (const field of ["kind", "type", "$$favoriteType"]) {
            for (const value of ["chart", "toplist"]) {
                f.calls.length = 0;
                f.hook("example.provider", id, { id, [field]: value });
                assert.notEqual(f.identity(), sheetIdentity);
                await f.fetch(null);
                for (const call of f.calls) {
                    assert.equal(call.request.entity.id, id);
                    assert.equal(call.request.entity.kind, "chart");
                    assert.equal(call.request.entity.type, "chart");
                }
                assert.equal(f.calls.length, 2, "Chart metadata and members both retain their collection kind");
            }
        }
    }
});

for (const [kind, file] of hooks) {
    test(`${kind} details preserve scalar IDs and force their route collection kind`, async () => {
        for (const id of [42, "42"]) {
            for (const saved of [false, true]) {
                const f = fixture(file);
                const entity = {
                    platform: "example.provider",
                    id,
                    title: "Collection",
                    type: kind === "chart" ? "toplist" : "track",
                    kind: "music",
                    $pluginDelegateId: "example.provider",
                };
                const result = kind === "sheet"
                    ? f.hook(entity.platform, id, saved ? entity : undefined)
                    : kind === "chart"
                        ? f.hook(saved ? entity : { platform: entity.platform, id, title: "Chart" }, entity.platform)
                        : kind === "artist" ? f.hook(entity, "album") : f.hook(entity);
                const expectedErrorIndex = kind === "chart" ? 3 : 4;
                assert.equal(kind === "artist" ? result.error : result[expectedErrorIndex], f.error);
                if (kind === "album") {
                    assert.equal(result[1].kind, "album");
                    assert.equal(result[1].type, "album");
                }
                await f.fetch(null);
                await f.fetch("continuation");
                const members = f.calls.filter((call) => call.capability === "collections.members");
                assert.equal(members.length, 2);
                for (const call of f.calls) {
                    assert.equal(call.delegate.platform, "example.provider");
                    assert.equal(call.request.entity.id, id);
                    assert.equal(call.request.entity.type, kind);
                    assert.equal(call.request.entity.kind, kind);
                }
                assert.equal(members[0].request.kind, kind === "artist" ? "album" : "music");
                assert.equal(members[1].request.cursor, "continuation");
                assert.equal(f.calls.filter((call) => call.capability === "collections.get").length, kind === "artist" || kind === "chart" ? 0 : 1);
            }
        }
    });
}
