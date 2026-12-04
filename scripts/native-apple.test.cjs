const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const http = require("node:http");
const { once } = require("node:events");
const { client } = require("./plugin-runtime-smoke.cjs");

// Synthetic SAMPLE-AES fixture, matching the independently pinned native crypto vector.
const expected = Buffer.from("096f6d676977358f00777d5f2187cddf71aa1ff0cd8e7bdc008a5708fd16bba4611a6f20fd7e8b6c00fa8718ed262b14518aff10edae1bfc006af7e8ddf69b0441facf401d9e2b8c00daa7f8cd060bf4505152", "hex");
const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
const atom = (kind, body) => Buffer.concat([u32(body.length + 8), Buffer.from(kind), body]);
const full = (kind, flags, body) => atom(kind, Buffer.concat([u32(flags), body]));
function boxes(bytes) {
    const result = [];
    for (let offset = 0; offset < bytes.length;) {
        const length = bytes.readUInt32BE(offset);
        assert.ok(length >= 8 && offset + length <= bytes.length);
        result.push({ kind: bytes.toString("ascii", offset + 4, offset + 8), body: bytes.subarray(offset + 8, offset + length), bytes: bytes.subarray(offset, offset + length) });
        offset += length;
    }
    return result;
}
const find = (bytes, kind) => { const b = boxes(bytes).find((b) => b.kind === kind); assert.ok(b, kind); return b; };
function fixture() {
    const original = fs.readFileSync(path.join(__dirname, "../plugin-runtime/rust/crates/baka-proxy/tests/fixtures/alac/tone-aac.m4a"));
    const track = find(find(original, "moov").body, "trak");
    const trackId = find(track.body, "tkhd").body.readUInt32BE(12);
    function protectedBox(box) {
        if (box.kind === "stsd") {
            const entry = boxes(box.body.subarray(8))[0];
            const tenc = Buffer.alloc(24); tenc[6] = 1;
            const sinf = atom("sinf", Buffer.concat([
                atom("frma", Buffer.from(entry.kind)), full("schm", 0, Buffer.concat([Buffer.from("cbcs"), u32(0x10000)])),
                atom("schi", atom("tenc", tenc)),
            ]));
            return atom("stsd", Buffer.concat([box.body.subarray(0, 8), atom("enca", Buffer.concat([entry.body, sinf]))]));
        }
        if (["moov", "trak", "mdia", "minf", "stbl"].includes(box.kind)) return atom(box.kind, Buffer.concat(boxes(box.body).map(protectedBox)));
        return box.bytes;
    }
    const init = Buffer.concat([find(original, "ftyp").bytes, protectedBox(find(original, "moov"))]);
    const moof = (delta) => atom("moof", atom("traf", Buffer.concat([
        full("tfhd", 0x20000, u32(trackId)), full("trun", 0x301, Buffer.concat([1, delta, 1024, 83].map(u32))),
        full("senc", 0, u32(1)),
    ])));
    const segment = Buffer.concat([moof(moof(0).length + 8), atom("mdat", Buffer.from(Array.from({ length: 83 }, (_, i) => i)))]);
    return { init, segment, media: Buffer.concat([init, segment]) };
}
async function main() {
    const data = fixture();
    const faults = [];
    let expired = false;
    const server = http.createServer((request, response) => {
        try {
            assert.equal(request.headers.authorization, undefined, "provider credentials must not reach audio HTTP");
            const fresh = request.url.startsWith("/fresh");
            if (request.url.endsWith(".m3u8")) {
                response.end(`#EXTM3U\n#EXT-X-MAP:URI="${fresh ? "fresh-media" : "media"}",BYTERANGE="${data.init.length}@0"\n#EXT-X-KEY:METHOD=SAMPLE-AES,KEYFORMAT="com.apple.streamingkeydelivery",URI="skd://itunes.apple.com/P0/s1/e1"\n#EXT-X-BYTERANGE:${data.segment.length}@${data.init.length}\n${fresh ? "fresh-media" : "media"}\n#EXT-X-ENDLIST\n`);
                return;
            }
            if (expired && !fresh) { response.writeHead(403).end(); return; }
            const match = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range || "");
            assert.ok(match);
            const start = Number(match[1]), end = Number(match[2]);
            response.writeHead(206, { "content-range": `bytes ${start}-${end}/${data.media.length}`, "content-length": end - start + 1 });
            response.end(data.media.subarray(start, end + 1));
        } catch (error) { faults.push(error); response.writeHead(500).end(); }
    });
    server.listen(0, "127.0.0.1"); await once(server, "listening");
    const origin = `http://127.0.0.1:${server.address().port}`;
    const template = {
        ctx: Buffer.from(Array.from({ length: 0x8000 }, (_, i) => (i * 37 + 11) % 256)).toString("base64"),
        state: Buffer.from(Array.from({ length: 0x2000 }, (_, i) => (i * 13 + 7) % 256)).toString("base64"),
        rdx: "0", rcx: "0", rax: "0", r9: "0", rbp: "0",
    };
    const source = `// @baka-provider 2
let resolves=0,keys=0;module.exports={manifest:{apiVersion:2,kind:"provider",id:"org.fixture.apple",sourceId:"fixture.apple",name:"Apple fixture",author:"Tests",version:"1.0.0",capabilities:["media.resolve","media.license","entities.get"]},handlers:{
media:{resolve:()=>({type:"apple-hls",quality:"flac",appleMusic:{version:1,playlistUrl:${JSON.stringify(origin)}+(++resolves>1?"/fresh.m3u8":"/p.m3u8"),adamId:"123",keyEndpoint:"/fixture/key"}}),
license:({payload})=>{if(payload.adamId!=="123"||payload.uri!=="skd://itunes.apple.com/P0/s1/e1"||payload.keyEndpoint!=="/fixture/key")throw Error("invalid callback");keys++;return ${JSON.stringify(template)};}},
entities:{get:()=>({resolves,keys})}}};`;
    const runtime = client();
    const storageRoot = fs.mkdtempSync(path.join(os.tmpdir(), "baka-apple-native-"));
    const load = () => runtime.call("load", { pluginId: "org.fixture.apple", code: source, settings: {}, storageRoot });
    const invoke = (capability, request = {}) => runtime.call("invoke", { pluginId: "org.fixture.apple", capability, request });
    try {
        await load();
        const result = await invoke("media.resolve", { entity: { id: "123", type: "music" }, quality: "flac" });
        assert.match(result.url, /^http:\/\/127\.0\.0\.1:\d+\/stream\/[a-f0-9]+\.m4a$/);
        assert.equal(result.appleMusic, undefined);
        assert.equal(result.type, undefined);
        expired = true;
        const response = await fetch(result.url); assert.equal(response.status, 200);
        const plain = Buffer.from(await response.arrayBuffer());
        assert.deepEqual(find(plain, "mdat").body, expected, "real native plugin license callback must decrypt exact sample bytes");
        const range = await fetch(result.url, { headers: { range: "bytes=8-31" } });
        assert.equal(range.status, 206); assert.deepEqual(Buffer.from(await range.arrayBuffer()), plain.subarray(8, 32));
        const invalid = await fetch(result.url, { headers: { range: "bytes=999999999-" } }); assert.equal(invalid.status, 416);
        const counts = await invoke("entities.get"); assert.equal(counts.resolves, 2); assert.ok(counts.keys >= 2);
        await load();
        const retired = await fetch(result.url).catch(() => null); assert.ok(!retired || retired.status >= 400, "replacement must revoke existing media URLs");
        expired = false;
        const next = await invoke("media.resolve");
        await runtime.call("unload", { pluginId: "org.fixture.apple" });
        const unloaded = await fetch(next.url).catch(() => null); assert.ok(!unloaded || unloaded.status >= 400);
        assert.deepEqual(faults, []);
        console.log("native-apple: real QuickJS license/refresh, sample plaintext, Range/seek, replacement and unload passed");
    } finally {
        await runtime.close(); server.closeAllConnections(); await new Promise((resolve) => server.close(resolve));
        fs.rmSync(storageRoot, { recursive: true, force: true });
    }
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
