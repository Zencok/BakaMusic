const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const http = require("node:http");
const Module = require("node:module");
const { once } = require("node:events");
const { createHash } = require("node:crypto");
const ts = require("typescript");
const { client } = require("./plugin-runtime-smoke.cjs");

const root = path.resolve(__dirname, "..");
const pluginsRoot = path.resolve(process.env.BAKA_PLUGINS_ROOT || path.join(root, "../baka-plugins"));
const endpointFile = path.join(pluginsRoot, "functions/v2-plugin.js");
const md5 = (value) => createHash("md5").update(value).digest("hex");
const hashes = ["A", "B", "C", "D"].map((character) => character.repeat(32));
// Include zero, high-bit bytes, and both signed extremes: JSON/text transport
// would change this body and fail the independent wire-signature assertion.
const pcm = Buffer.from([0, 0, 255, 127, 0, 128, 255, 255, 35, 128, 170, 85]);
const payload = { audioBase64: pcm.toString("base64"), format: "s16le", sampleRate: 8000, channels: 1 };

function appMethods(pluginId, invokeRaw) {
    const filename = path.join(root, "src/shared/plugin-manager/main/plugin-methods.ts");
    const loaded = new Module(filename, module);
    const stubs = {
        "@/common/media-util": {
            getDeclaredQualityKeys: (entity) => Object.keys(entity.qualities || {}),
            getInternalData: () => undefined,
        },
        "@/common/file-util": {},
        "./lyric-decrypt": {},
        "@shared/service-manager/main": {},
        "@shared/ipc-security/main": {},
        "./internal-plugins/local-file-access": {},
    };
    loaded.require = (name) => Object.hasOwn(stubs, name) ? stubs[name] : require(name);
    loaded._compile(ts.transpileModule(fs.readFileSync(filename, "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true },
    }).outputText, filename);
    return new loaded.exports.default({ id: pluginId, invokeRaw });
}

async function main() {
    if (!fs.existsSync(endpointFile)) {
        console.log("SKIP song-recognition-native: public provider checkout unavailable; set BAKA_PLUGINS_ROOT to run cross-repository integration");
        return;
    }
    // Generate the exact public distribution source. Never duplicate the KG
    // implementation into an application fixture or replace its SDK functions.
    const generated = await require(endpointFile).handler({ httpMethod: "GET", path: "/v2/plugins/kg.js",
        queryStringParameters: { source: "ikun", key: "recognition-test-key" } });
    assert.equal(generated.statusCode, 200);
    assert.match(generated.body, /recognition\.identify/);
    const requests = [];
    const failures = [];
    let recognitionReply = { status: 1, error_code: 0, data: [
        { hash: hashes[3], songname: "Second", dist: 0.6 },
        null, "invalid", {}, { hash: "0".repeat(32) },
        { hash: hashes[0], hash_320: hashes[1], hash_flac: hashes[2],
            songname: "Recognized song", singername: "Recognized artist", timelength: 230000,
            album: [{ albumname: "Album", album_id: "123", sizable_cover: "http://c1.kgimg.com/{size}/cover.jpg" }],
            album_audio_id: "456", dist: 0.05 },
    ] };
    let recognitionStatus = 200;
    const server = http.createServer(async (request, response) => {
        try {
            const chunks = [];
            for await (const chunk of request) chunks.push(chunk);
            const body = Buffer.concat(chunks);
            const url = new URL(request.url, "http://localhost");
            requests.push({ pathname: url.pathname, body });
            response.setHeader("Content-Type", "application/json");
            if (url.pathname === "/fingerprint.service/v1/music_trackid_mulit") {
                assert.equal(request.method, "POST");
                assert.deepEqual(body, pcm, "native SDK must send raw decoded PCM bytes");
                const params = Object.fromEntries(url.searchParams);
                assert.equal(url.searchParams.size, 12);
                for (const [key, value] of Object.entries({ area_code: "1", appid: "1005", clientver: "20489",
                    dfid: "-", include_unpublish: "1", multi_result: "1", useid: "0", uuid: "-",
                    mid: md5("bakamusic-recognize-device-v1") })) assert.equal(params[key], value, key);
                assert.equal(params.clienttime, String(Math.floor(Number(params.fpid) / 1000)));
                assert.ok(Math.abs(Date.now() - Number(params.fpid)) < 30000);
                const salt = "OIlwieks28dk2k092lksi2UIkp";
                const signed = Object.keys(params).filter((key) => key !== "signature").sort()
                    .map((key) => `${key}=${params[key]}`).join("");
                assert.equal(params.signature, md5(Buffer.concat([Buffer.from(salt + signed), pcm, Buffer.from(salt)])));
                for (const [key, value] of Object.entries({ dfid: "-", clienttime: params.clienttime, mid: params.mid,
                    "kg-rc": "1", "kg-thash": "5d816a0", "kg-rec": "1", "kg-rf": "B9EDA08A64250DEFFBCADDEE00F8F25F",
                    "user-agent": "KuGou/11490 (Android)", "content-type": "application/octet-stream" })) {
                    assert.equal(request.headers[key], value, key);
                }
                response.statusCode = recognitionStatus;
                response.end(typeof recognitionReply === "string" ? recognitionReply : JSON.stringify(recognitionReply));
                return;
            }
            if (url.pathname === "/v3/album_audio/audio") {
                assert.equal(JSON.parse(body).data[0].hash, hashes[0]);
                response.end(JSON.stringify({ status: 1, data: [[{ songname: "Hydrated song", author_name: "Artist",
                    album_info: { album_name: "Album", album_id: "123", sizable_cover: "https://images.example/{size}/cover.jpg" },
                    audio_info: { timelength: 230000 } }]] }));
                return;
            }
            if (url.pathname === "/goodsmstore/v1/get_res_privilege") {
                assert.equal(JSON.parse(body).resource[0].hash, hashes[0]);
                response.end(JSON.stringify({ error_code: 0, data: [{ hash: hashes[0],
                    relate_goods: ["128", "320", "flac"].map((quality, index) => ({ quality, hash: hashes[index],
                        info: { filesize: (index + 1) * 1048576 } })) }] }));
                return;
            }
            if (url.pathname === "/app/getUrl") {
                const sourceRequest = JSON.parse(body);
                assert.equal(sourceRequest.platform, "kugou");
                assert.equal(sourceRequest.musicId, hashes[0].toLowerCase());
                assert.equal(sourceRequest.quality, "flac");
                assert.equal(sourceRequest.authst, "recognition-test-key");
                response.end(JSON.stringify({ code: 200, url: "https://audio.example/recognized.flac", quality: "flac" }));
                return;
            }
            assert.fail(`Unexpected provider request: ${url.pathname}`);
        } catch (error) {
            failures.push(error);
            console.error("Local recognition transport assertion:", error);
            response.statusCode = 500;
            response.end(JSON.stringify({ error: error.message }));
        }
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    const origin = `http://127.0.0.1:${server.address().port}`;
    // Redirect only URL origins in this in-memory test copy. All provider
    // handlers, signing, byte conversion and native SDK transport stay intact.
    const code = generated.body.replace(/https?:\/\/[A-Za-z0-9_.:-]+/g, origin);
    const storageRoot = fs.mkdtempSync(path.join(os.tmpdir(), "baka-recognition-native-"));
    let service;
    try {
        service = client();
        assert.deepEqual(await service.call("health"), { protocolVersion: 2, runtime: "rust-quickjs-v2" });
        const inspected = await service.call("inspect", { code, settings: {} });
        assert.equal(inspected.id, "cc.baka.kg");
        assert.ok(inspected.manifest.capabilities.includes("recognition.identify"));
        await service.call("load", { pluginId: inspected.id, code, settings: {}, storageRoot });
        const invokeRaw = (capability, request) => service.call("invoke", { pluginId: inspected.id, capability, request });
        const methods = appMethods(inspected.id, invokeRaw);
        const identify = (value = payload) => methods.invoke("recognition.identify", { payload: value });
        const result = await identify();
        assert.deepEqual(Object.keys(result), ["candidates"]);
        assert.equal(result.candidates.length, 2);
        const candidate = result.candidates[0];
        assert.equal(candidate.id, hashes[0]);
        assert.equal(candidate.hash, hashes[0]);
        assert.equal(candidate.type, "music");
        assert.equal(candidate.title, "Recognized song");
        assert.equal(candidate.artist, "Recognized artist");
        assert.equal(candidate.duration, 230);
        assert.equal(candidate.album_id, "123");
        assert.equal(candidate.album_audio_id, "456");
        assert.equal(candidate.artwork, "https://imge.kugou.com/400/cover.jpg");
        assert.equal(candidate.confidence, 0.95);
        for (const item of result.candidates) {
            assert.equal(item.platform, inspected.id);
            assert.equal(item.$pluginDelegateHash, inspected.id);
        }
        assert.equal(candidate.qualities.flac.hash, hashes[2]);
        assert.equal(candidate.qualities.flac.size, undefined, "recognition only provides quality hashes");
        const detail = await methods.invoke("entities.get", { entity: candidate });
        assert.equal(detail.title, "Hydrated song");
        assert.equal(detail.platform, inspected.id);
        assert.equal(detail.$pluginDelegateHash, inspected.id);
        for (const [index, quality] of ["128k", "320k", "flac"].entries()) {
            assert.equal(detail.qualities[quality].hash, hashes[index]);
            assert.ok(detail.qualities[quality].size, `${quality} must acquire a size from details`);
        }
        assert.ok(requests.some((item) => item.pathname === "/goodsmstore/v1/get_res_privilege"));
        const entity = { ...candidate, ...detail };
        const direct = await methods.invoke("media.resolve", { entity, quality: "flac" });
        assert.equal(direct.url, "https://audio.example/recognized.flac");
        assert.equal(direct.quality, "flac");

        const prepared = await invokeRaw("media.prepare", { entity, quality: "flac" });
        assert.equal(prepared.protocol, "lx");
        assert.equal(prepared.source, "kg");
        assert.equal(prepared.musicInfo.songmid, hashes[0]);
        assert.equal(prepared.musicInfo.qualities.flac.hash, hashes[2]);
        const lxSource = `/** @name Recognition native resolver */
lx.on('request', ({source,action,info}) => {
 if(source !== 'kg' || action !== 'musicUrl' || info.type !== 'flac' ||
    info.musicInfo.songmid !== '${hashes[0]}' || info.musicInfo.qualities.flac.hash !== '${hashes[2]}' ||
    !info.musicInfo.qualities.flac.size) throw Error('recognition metadata lost before LX');
 return 'https://audio.example/lx-recognized.flac';
});
lx.send('inited', {sources:{kg:{type:'music',actions:['musicUrl'],qualitys:['128k','flac']}}});`;
        const resolver = await service.call("prepareImport", { source: lxSource, kind: "lx", name: "recognition-resolver.js" });
        assert.equal(resolver.manifest.kind, "resolver");
        assert.ok(resolver.manifest.sources.includes(inspected.manifest.sourceId));
        await service.call("load", { pluginId: resolver.id, code: resolver.source, settings: {}, storageRoot });
        // Use the application's binding request envelope and media adapter.
        // Registry persistence and permission guards are covered separately.
        const resolved = await methods.invoke("media.resolve", { entity, quality: "flac" }, () => service.call("invoke", {
            pluginId: resolver.id, capability: "media.resolve", request: {
                providerId: inspected.id, sourceId: inspected.manifest.sourceId, entity, quality: "flac", context: prepared,
            },
        }));
        assert.equal(resolved.url, "https://audio.example/lx-recognized.flac");

        const beforeInvalid = requests.length;
        for (const invalid of [null, {}, { ...payload, audioBase64: "" }, { ...payload, audioBase64: "%%==" },
            { ...payload, audioBase64: "AA==" }, { ...payload, sampleRate: 16000 }, { ...payload, channels: 2 },
            { ...payload, format: "f32le" }]) {
            await assert.rejects(identify(invalid), /Recognition requires|Invalid recognition audio/);
        }
        assert.equal(requests.length, beforeInvalid, "invalid audio must fail before transport");
        recognitionReply = { status: 1, error_code: 0, data: [] };
        assert.deepEqual(await identify(), { candidates: [] });
        for (const invalid of [{ status: 0, data: [] }, { error_code: 9, data: [] }, {}, "not-json"]) {
            recognitionReply = invalid;
            await assert.rejects(identify(), (error) => error.data?.failureCode === "temporary_unavailable");
        }
        recognitionStatus = 429;
        await assert.rejects(identify(), (error) => error.data?.failureCode === "rate_limited");
        recognitionStatus = 503;
        await assert.rejects(identify(), (error) => error.data?.failureCode === "temporary_unavailable");
        assert.deepEqual(failures, [], "local wire assertions must all pass");
        console.log("song-recognition-native: generated public KG, raw signed PCM, app normalization, details, media and native LX chain passed (local HTTP only)");
    } finally {
        if (service) await service.close();
        server.closeAllConnections();
        await new Promise((resolve) => server.close(resolve));
        fs.rmSync(storageRoot, { recursive: true, force: true });
    }
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
