import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

function loadModule(path, imports = {}, globals = {}) {
    const source = readFileSync(new URL(path, import.meta.url), "utf8");
    const output = ts.transpileModule(source, {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const exports = {};
    vm.runInNewContext(output, {
        exports,
        require(name) {
            if (!(name in imports)) throw new Error(`Unexpected import: ${name}`);
            return imports[name];
        },
        ...globals,
    });
    return exports;
}

const routing = loadModule("../common/plugin-routing.ts");
const providerId = "example.provider";
const plain = (value) => JSON.parse(JSON.stringify(value));

function bridgeFixture(invoke) {
    const calls = [];
    const hostApi = {
        async pluginsInvoke(...args) {
            calls.push(args);
            return invoke(...args);
        },
    };
    const window = { addEventListener() {} };
    const bridge = loadModule("./install.ts", {
        "@tauri-apps/api/core": {},
        "@tauri-apps/api/event": {},
        "@tauri-apps/api/window": {},
        "@/common/constant": { localPluginHash: "local", DownloadState: {}, PlayerState: {} },
        "@/common/plugin-routing": routing,
        "@/host-api": { hostApi, normalizeHostError: (error) => error },
        "@shared/app-config/default-app-config": { default: {} },
        "@shared/themepack/default-theme": {},
        "../../res/lang/en-US.json": { default: {} },
        "../../res/lang/zh-CN.json": { default: {} },
        "../../res/lang/zh-TW.json": { default: {} },
    }, { window });
    bridge.installTauriBridge("main");
    return { invoke: window["@shared/plugin-manager"].invoke, calls };
}

test("provider ownership takes precedence over media ID and localized platform", () => {
    assert.equal(routing.resolvePluginProviderId({ id: 0, platform: "localized", $pluginDelegateId: providerId }), providerId);
    assert.equal(routing.resolvePluginProviderId({ id: "album-id", platform: "localized", $pluginDelegateHash: providerId }), providerId);
    assert.equal(routing.resolvePluginProviderId({ id: 42, platform: providerId }), providerId);
    assert.equal(routing.resolvePluginProviderId({ id: "album-id", platform: "  ", hash: providerId }), providerId);
    assert.equal(routing.resolvePluginProviderId({ id: providerId }), providerId);
    assert.equal(routing.resolvePluginProviderId({ id: 42 }), "");
});

for (const kind of ["album", "artist", "sheet"]) {
    for (const id of [0, 123, "00123"]) {
        test(`bridge search -> ${kind} metadata/members preserves ${JSON.stringify(id)} identity`, async () => {
            const fixture = bridgeFixture((pluginId, capability, request) => {
                if (pluginId !== providerId) throw { code: "not_loaded", message: `Plugin '${pluginId}' is not loaded` };
                if (capability === "search") {
                    return { items: [{ id, platform: "本地化来源", title: "Result", vendor: { token: "opaque" } }], nextCursor: null };
                }
                assert.equal(request.entity.id, id);
                assert.equal(request.entity.kind, kind);
                if (capability === "collections.get" || capability === "entities.get") {
                    return { id, title: "Metadata", vendorMetadata: true };
                }
                assert.equal(capability, "collections.members");
                assert.equal(request.kind, "music");
                return {
                    items: [{ id: request.cursor ? "track-two" : "track-one", platform: "本地化来源", extra: [1, 2] }],
                    entity: { id, title: "Collection", vendorMetadata: true },
                    nextCursor: request.cursor ? null : "page-two",
                    revision: "snapshot-one",
                };
            });
            const search = await fixture.invoke({ id: providerId }, "search", { query: "test", kind, cursor: null, limit: 30 });
            assert.equal(search.ok, true);
            const entity = search.value.items[0];
            assert.equal(entity.platform, providerId);
            assert.equal(entity.kind, kind);
            assert.equal(entity.id, id);
            assert.deepEqual(plain(entity.vendor), { token: "opaque" });
            const metadata = await fixture.invoke(entity, kind === "artist" ? "entities.get" : "collections.get", { entity });
            assert.equal(metadata.ok, true);
            assert.equal(metadata.value.kind, kind);
            assert.equal(metadata.value.id, id);
            const first = await fixture.invoke(entity, "collections.members", { entity, kind: "music", cursor: null, limit: 50 });
            assert.equal(first.ok, true);
            assert.equal(first.value.items[0].kind, "music");
            assert.equal(first.value.entity.kind, kind);
            assert.equal(first.value.entity.platform, providerId);
            assert.equal(first.value.revision, "snapshot-one");
            assert.equal(first.value.nextCursor, "page-two");
            assert.deepEqual(plain(first.value.items[0].extra), [1, 2]);
            const second = await fixture.invoke(entity, "collections.members", { entity, kind: "music", cursor: first.value.nextCursor, limit: 50 });
            assert.equal(second.ok, true);
            assert.equal(second.value.nextCursor, null);
            assert.equal(second.value.items[0].id, "track-two");
            assert.ok(fixture.calls.every(([pluginId]) => pluginId === providerId));
        });
    }
}

test("member kind differs from collection kind and explicit returned kind survives", () => {
    const result = routing.normalizePluginResult("collections.members", providerId, {
        items: [{ id: "album" }], entity: { id: "artist" }, nextCursor: null,
    }, { entity: { id: "artist", kind: "artist" }, kind: "album" });
    assert.equal(result.items[0].kind, "album");
    assert.equal(result.entity.kind, "artist");
    const explicit = routing.normalizePluginResult("links.resolve", providerId, { id: "chart", kind: "chart" }, { kind: "sheet" });
    assert.equal(explicit.kind, "chart");
});

test("discovery and link resolution supply missing collection kinds", () => {
    for (const [capability, kind] of [["discovery.playlists", "sheet"], ["discovery.charts", "chart"]]) {
        const page = routing.normalizePluginResult(capability, providerId, { items: [{ id: 7 }], nextCursor: null });
        assert.equal(page.items[0].kind, kind);
    }
    const entity = routing.normalizePluginResult("links.resolve", providerId, { id: 7 }, { kind: "sheet" });
    assert.equal(entity.kind, "sheet");
    assert.equal(routing.normalizePluginResult("collections.get", providerId, null), null);
});

test("bridge returns original host error code and message and rejects missing provider", async () => {
    const error = { code: "provider_failed", message: "Source rejected collection" };
    const fixture = bridgeFixture(() => { throw error; });
    const response = await fixture.invoke({ id: "media-id", platform: providerId }, "collections.members", { entity: { id: "media-id" }, kind: "music" });
    assert.deepEqual(plain(response), { ok: false, error });
    const invalid = await fixture.invoke({ id: 123 }, "collections.members", {});
    assert.equal(invalid.ok, false);
    assert.equal(invalid.error.code, "invalid_plugin");
    assert.equal(fixture.calls.length, 1);
});

test("V2 track artist and album navigation preserves scalar IDs, singerList, and provider aliases", () => {
    const constant = loadModule("../common/constant.ts");
    const timeUtil = loadModule("../common/time-util.ts");
    const mediaUtil = loadModule("../common/media-util.ts", {
        immer: { produce: (base, fn) => { const next = structuredClone(base); fn(next); return next; }, setAutoFreeze() {} },
        "./constant": constant,
        "./time-util": timeUtil,
    });
    const entityRef = loadModule("../common/plugin-entity-ref.ts");
    const identity = loadModule("../common/music-identity.ts", {
        "./media-util": mediaUtil,
        "./plugin-entity-ref": entityRef,
    });

    const qqTrack = {
        platform: "cc.baka.qq",
        id: 101,
        title: "Track",
        artist: "Singer A, Singer B",
        singerList: [
            { id: 42, mid: "001SingerMidA", name: "Singer A" },
            { id: 0, mid: "002SingerMidB", name: "Singer B" },
        ],
        album: "Album",
        albumid: 88,
        albummid: "003AlbumMid",
    };
    const qqArtists = identity.getNavigableArtists(qqTrack);
    assert.equal(qqArtists.length, 2);
    assert.equal(qqArtists[0].artistItem.id, 42);
    assert.equal(qqArtists[0].artistItem.singerMID, "001SingerMidA");
    assert.equal(qqArtists[1].artistItem.id, 0);
    assert.equal(qqArtists[1].artistItem.singerMID, "002SingerMidB");

    const qqAlbum = identity.buildAlbumItemFromMusic(qqTrack);
    assert.equal(qqAlbum.id, 88);
    assert.equal(qqAlbum.albumMID, "003AlbumMid");
    assert.equal(qqAlbum.albummid, "003AlbumMid");

    assert.deepEqual(
        JSON.parse(identity.buildMusicArtistCopyPayload(qqTrack)),
        [
            { providerId: "cc.baka.qq", kind: "artist", id: 42 },
            { providerId: "cc.baka.qq", kind: "artist", id: 0 },
        ],
    );
    assert.deepEqual(
        JSON.parse(identity.buildMusicArtistCopyPayload({ ...qqTrack, artists: [{ id: 0 }] })),
        { providerId: "cc.baka.qq", kind: "artist", id: 0 },
    );
    assert.deepEqual(
        JSON.parse(identity.buildMusicAlbumCopyPayload(qqTrack)),
        { providerId: "cc.baka.qq", kind: "album", id: 88 },
    );

    const kgTrack = {
        platform: "cc.baka.kg",
        id: "hash-1",
        title: "Track",
        singerList: [{ id: "artist-kg", name: "KG Singer" }],
        album: "KG Album",
        album_id: "kg-album-1",
    };
    assert.equal(identity.getNavigableArtists(kgTrack)[0].artistItem.id, "artist-kg");
    assert.equal(identity.buildAlbumItemFromMusic(kgTrack).id, "kg-album-1");
});

test("local tracks resolve media and lyrics without mistaking local hash ids for paths", async () => {
    const localLyricReads = [];
    const hostApi = {
        async localReadLyric(path) {
            localLyricReads.push(path);
            return { rawLrc: "[00:00.00]test", format: "lrc" };
        },
        async pluginsInvoke() {
            throw new Error("local provider must not invoke plugin host");
        },
    };
    const window = { addEventListener() {} };
    const bridge = loadModule("./install.ts", {
        "@tauri-apps/api/core": {},
        "@tauri-apps/api/event": {},
        "@tauri-apps/api/window": {},
        "@/common/constant": { localPluginHash: "本地", DownloadState: {}, PlayerState: {} },
        "@/common/plugin-routing": routing,
        "@/host-api": { hostApi, normalizeHostError: (error) => error },
        "@shared/app-config/default-app-config": { default: {} },
        "@shared/themepack/default-theme": {},
        "../../res/lang/en-US.json": { default: {} },
        "../../res/lang/zh-CN.json": { default: {} },
        "../../res/lang/zh-TW.json": { default: {} },
    }, { window });
    bridge.installTauriBridge("main");
    const pm = window["@shared/plugin-manager"];

    const fromLocalPath = await pm.invoke({ platform: "本地" }, "media.resolve", {
        entity: { platform: "本地", id: "local:deadbeef", $$localPath: "", localPath: "D:\\Music\\song.flac" },
        quality: "flac",
    });
    assert.deepEqual(plain(fromLocalPath), { ok: true, value: { url: "D:\\Music\\song.flac" } });

    const missingPath = await pm.invoke({ platform: "本地" }, "media.resolve", {
        entity: { platform: "本地", id: "local:deadbeef", $$localPath: "", localPath: "" },
        quality: "flac",
    });
    assert.deepEqual(plain(missingPath), { ok: true, value: null });

    const lyric = await pm.invoke({ platform: "本地" }, "lyrics.get", {
        entity: { platform: "本地", id: "local:deadbeef", $$localPath: "D:\\Music\\song.flac" },
    });
    assert.deepEqual(plain(lyric), { ok: true, value: { rawLrc: "[00:00.00]test", format: "lrc" } });
    assert.deepEqual(localLyricReads, ["D:\\Music\\song.flac"]);

    const pluginMedia = loadModule("../renderer/core/track-player/plugin-media.ts", {
        "@/common/media-util": { isV2Media: () => false },
    }, { URL });
    assert.equal(
        pluginMedia.normalizeNativeSourceUrl("http://asset.localhost/C%3A%5CMusic%5Ctrack.flac"),
        "C:\\Music\\track.flac",
    );
    assert.equal(
        pluginMedia.normalizeNativeSourceUrl("asset://localhost/home/user/track.mp3"),
        "/home/user/track.mp3",
    );
    assert.equal(
        pluginMedia.normalizeNativeSourceUrl("https://cdn.example.com/audio.mp3"),
        "https://cdn.example.com/audio.mp3",
    );
    assert.equal(
        pluginMedia.extractLocalTrackPath({ $$localPath: "", localPath: "http://asset.localhost/D%3A%2FMusic%2Fa.wav" }),
        "D:/Music/a.wav",
    );
});
