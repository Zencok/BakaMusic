const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const vm = require("node:vm");
const crypto = require("node:crypto");
const http = require("node:http");
const { once } = require("node:events");
const { client } = require("./plugin-runtime-smoke.cjs");
const fixture = path.join(__dirname, "fixtures/lx-mobile");
const preload = fs.readFileSync(path.join(fixture, "user-api-preload.js"), "utf8");
const publicKey = fs.readFileSync(path.join(fixture, "rsa-public.pem"), "utf8");
assert.equal(crypto.createHash("sha256").update(fs.readFileSync(path.join(fixture, "user-api-preload.js"))).digest("hex"), "6ce27cb1fa23f68e952280c5ef69f97166b57795d740b79abfed68379a0ec2ea", "upstream oracle snapshot must stay unmodified");
const tick = () => new Promise((resolve) => setImmediate(resolve));
const bounded = (promise, message) => {
    let timer;
    return Promise.race([promise, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(message)), 5000); })]).finally(() => clearTimeout(timer));
};
function javaUtf8(value) {
    return Buffer.from(value.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g, (part) => part.length === 2 ? part : "?"), "utf8");
}
function javaCrypto(operation) { try { return operation(); } catch { return ""; } }
function oracle(source) {
    const calls = [];
    const timers = new Set();
    const context = vm.createContext({
        console: { log() {} },
        __lx_native_call__: (_key, action, text) => { calls.push({ action, data: JSON.parse(text) }); },
        __lx_native_call__set_timeout: (id, delay) => {
            const timer = setTimeout(() => { timers.delete(timer); context.__lx_native__("fixture-key", "__set_timeout__", JSON.stringify(id)); }, delay);
            timers.add(timer);
        },
        __lx_native_call__utils_str2b64: (value) => javaUtf8(value).toString("base64"),
        __lx_native_call__utils_b642buf: (value) => JSON.stringify([...Buffer.from(value, "base64")].map((byte) => byte > 127 ? byte - 256 : byte)),
        __lx_native_call__utils_str2md5: (value) => crypto.createHash("md5").update(javaUtf8(decodeURIComponent(value.replace(/\+/g, " ")))).digest("hex"),
        __lx_native_call__utils_aes_encrypt: (data, key, iv, mode) => javaCrypto(() => {
            const rawKey = Buffer.from(key, "base64");
            const rawIv = Buffer.from(iv, "base64");
            const finalIv = Buffer.alloc(16); rawIv.copy(finalIv, 0, 0, 16);
            const cbc = mode.startsWith("AES/CBC");
            if (cbc && !iv) throw new Error("CBC requires an IV in Java");
            const cipher = crypto.createCipheriv(`aes-${rawKey.length * 8}-${cbc ? "cbc" : "ecb"}`, rawKey, cbc ? finalIv : null);
            return Buffer.concat([cipher.update(Buffer.from(data, "base64")), cipher.final()]).toString("base64");
        }),
        __lx_native_call__utils_rsa_encrypt: (data, key) => javaCrypto(() => {
            const parsed = crypto.createPublicKey({ key: Buffer.from(key, "base64"), type: "spki", format: "der" });
            const size = parsed.asymmetricKeyDetails.modulusLength / 8;
            const input = Buffer.from(data, "base64");
            if (input.length > size) throw new Error("RSA input too long");
            const padded = Buffer.alloc(size); input.copy(padded, size - input.length);
            return crypto.publicEncrypt({ key: parsed, padding: crypto.constants.RSA_NO_PADDING }, padded).toString("base64");
        }),
    });
    vm.runInContext(preload, context, { timeout: 2000 });
    context.lx_setup("fixture-key", "fixture-id", "Parity fixture", "", "0.0.1", "", "", source);
    vm.runInContext(source, context, { timeout: 2000 });
    return {
        calls,
        context,
        async invoke() {
            const key = `music-${calls.length}`;
            context.__lx_native__("fixture-key", "request", JSON.stringify({ requestKey: key, data: { source: "tx", action: "musicUrl", info: { type: "128k", musicInfo: { songmid: 42 } } } }));
            const deadline = Date.now() + 4500;
            const response = await bounded(new Promise((resolve, reject) => {
                const find = () => {
                    const value = calls.find((call) => call.action === "response" && call.data.requestKey === key)?.data;
                    if (value) resolve(value);
                    else if (Date.now() >= deadline) reject(new Error("mobile oracle timed out"));
                    else setTimeout(find, 1);
                };
                find();
            }), "actual mobile preload returned no response");
            assert.equal(response.status, true, response.errorMessage);
            return response.result.data;
        },
        close() { for (const timer of timers) clearTimeout(timer); },
    };
}
const init = "lx.send('inited',{sources:{tx:{type:'music',actions:['musicUrl'],qualitys:['128k','flac']}}});";
const wrap = (body) => `/** @name Parity fixture\n * @version 0.0.1\n */\nlx.on('request',async()=>{${body}});${init}`;
const encodeProbe = (expression) => wrap(`return 'https://fixture.invalid/result?value='+encodeURIComponent(JSON.stringify(${expression}));`);
const decodeProbe = (result) => JSON.parse(new URL(result.url).searchParams.get("value"));
async function main() {
    const service = client();
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "baka-lx-mobile-parity-"));
    const sockets = new Set();
    let started;
    let closed;
    const server = http.createServer((request, response) => {
        if (request.url === "/abort") {
            started?.(); request.socket.once("close", () => closed?.());
        } else {
            response.setHeader("Content-Type", "application/json");
            response.setHeader("X-Parity", "fixture");
            response.end('{"value":42}');
        }
    });
    server.on("connection", (socket) => { sockets.add(socket); socket.once("close", () => sockets.delete(socket)); });
    server.listen(0, "127.0.0.1"); await once(server, "listening");
    const origin = `http://127.0.0.1:${server.address().port}`;
    let sequence = 0;
    const native = async (source) => {
        const prepared = await service.call("prepareImport", { source, name: "parity.js", kind: "lx", id: `parity-${++sequence}` });
        await service.call("load", { pluginId: prepared.id, code: prepared.source, settings: {}, storageRoot: path.join(root, "storage") });
        return { prepared, invoke: () => service.call("invoke", { pluginId: prepared.id, capability: "media.resolve", request: { quality: "128k", context: { protocol: "lx", source: "qq", musicInfo: { songmid: 42 } } } }) };
    };
    try {
        const expressions = [
            "({env:lx.env,version:lx.version,name:lx.currentScriptInfo.name,versionInfo:lx.currentScriptInfo.version,raw:typeof lx.currentScriptInfo.rawScript,frozen:Object.isFrozen(lx)})",
            "(()=>{const b=lx.utils.buffer;const a=b.from('A中😀');let rejected=false;try{b.from(new Uint8Array([1,2]));}catch{rejected=true;}const raw=[65,66];return {bytes:Array.from(a),hex:b.bufToString(a,'hex'),text:b.bufToString(a),base64:b.bufToString([255,128,65],'base64'),binaryIdentity:b.bufToString(raw,'binary')===raw,rejected};})()",
            "({ascii:lx.utils.crypto.md5('abc'),unicode:lx.utils.crypto.md5('音乐😀 + %')})",
            "(()=>{const b=lx.utils.buffer,c=lx.utils.crypto,k=b.from('0123456789abcdef');const hex=x=>b.bufToString(x,'hex');return {cbcShort:hex(c.aesEncrypt('fixture','aes-128-cbc',k,[1,2])),cbcLong:hex(c.aesEncrypt('fixture','aes-128-cbc',k,Array(20).fill(3))),ecb:hex(c.aesEncrypt('fixture','aes-128-ecb',k,null)),invalid:hex(c.aesEncrypt('fixture','aes-128-ecb',[1],null))};})()",
            `lx.utils.buffer.bufToString(lx.utils.crypto.rsaEncrypt([1,2,3],${JSON.stringify(publicKey)}),'hex')`,
        ];
        for (const [index, expression] of expressions.entries()) {
            const source = encodeProbe(expression);
            const reference = oracle(source);
            try {
                const expected = decodeProbe(await reference.invoke());
                const current = await native(source);
                const actual = decodeProbe(await current.invoke());
                if (index === 0) {
                    assert.equal(expected.env, "mobile", "unmodified reference declares mobile");
                    assert.equal(actual.env, "desktop", "application deliberately retains desktop identity");
                    actual.env = expected.env;
                }
                assert.deepEqual(actual, expected, `mobile differential vector ${index}`);
            } finally { reference.close(); }
        }
        const qualitySource = `lx.on('request',async()=> 'https://fixture.invalid/ok');lx.send('inited',{sources:{tx:{type:'music',actions:['musicUrl','pic','invalid'],qualitys:['garbage','master','128k','flac','128k']},unknown:{type:'music',actions:['musicUrl'],qualitys:['128k']}}});`;
        const qualityOracle = oracle(qualitySource);
        try {
            const expected = qualityOracle.calls.find((call) => call.action === "init").data.info.sources.tx;
            const current = await native(qualitySource);
            assert.deepEqual(current.prepared.manifest.sources, ["qq.v1"]);
            assert.deepEqual(current.prepared.manifest.supportedQualities, expected.qualitys);
        } finally { qualityOracle.close(); }
        const ekey = "e".repeat(40);
        for (const payload of [
            { data: { url: "https://fixture.invalid/a.mflac", eKey: ekey, type: "flac", format: "mflac" } },
            { data: { url: "https://fixture.invalid/b.mgg", extra: { ekey } }, format: "mgg" },
            { url: "https://fixture.invalid/c.mflac", extra: { eKey: ekey }, quality: "flac" },
        ]) {
            const source = wrap(`return ${JSON.stringify(payload)};`);
            const reference = oracle(source);
            try {
                const expected = await reference.invoke();
                const current = await native(source);
                const actual = await current.invoke();
                assert.equal(actual.url, expected.url);
                assert.equal(actual.ekey, expected.ekey, "nested encryption key survives original mobile normalization");
                if (expected.format) assert.equal(actual.format, expected.format);
            } finally { reference.close(); }
        }
        for (const binary of [false, true]) {
            const source = wrap(`return await new Promise((resolve,reject)=>lx.request(${JSON.stringify(origin + "/callback")},{binary:${binary}},(error,response,body)=>{if(error)return reject(error);resolve('https://fixture.invalid/result?value='+encodeURIComponent(JSON.stringify({status:response.statusCode,keys:Object.keys(response).sort(),body,equal:response.body===body})));}));`);
            const reference = oracle(source);
            try {
                const expectedPromise = reference.invoke();
                await tick();
                const request = reference.calls.find((call) => call.action === "request");
                const body = binary ? { type: "Buffer", data: [...Buffer.from('{"value":42}')] } : { value: 42 };
                reference.context.__lx_native__("fixture-key", "response", JSON.stringify({ requestKey: request.data.requestKey, error: null, response: { statusCode: 200, statusMessage: "OK", headers: { "x-parity": "fixture" }, body } }));
                const expected = decodeProbe(await expectedPromise);
                const current = await native(source);
                assert.deepEqual(decodeProbe(await current.invoke()), expected, `mobile HTTP callback projection binary=${binary}`);
            } finally { reference.close(); }
        }
        const cancelSource = wrap(`return await new Promise((resolve,reject)=>{let count=0;const cancel=lx.request(${JSON.stringify(origin + "/abort")},{},(error,response,body)=>{count++;if(!error||response!==null||body!==null)return reject(Error('abort envelope'));setTimeout(()=>resolve('https://fixture.invalid/abort?count='+count),20);});setTimeout(cancel,100);});`);
        const began = new Promise((resolve) => { started = resolve; });
        const ended = new Promise((resolve) => { closed = resolve; });
        const reference = oracle(cancelSource);
        try {
            const expectedPromise = reference.invoke();
            await tick();
            const request = reference.calls.find((call) => call.action === "request");
            assert.ok(request);
            // The mobile Java host delivers the cancelled response asynchronously.
            await new Promise((resolve) => setTimeout(resolve, 110));
            assert.ok(reference.calls.some((call) => call.action === "cancelRequest" && call.data === request.data.requestKey));
            reference.context.__lx_native__("fixture-key", "response", JSON.stringify({ requestKey: request.data.requestKey, error: "request cancelled", response: null }));
            reference.context.__lx_native__("fixture-key", "response", JSON.stringify({ requestKey: request.data.requestKey, error: "late duplicate", response: null }));
            await new Promise((resolve) => setTimeout(resolve, 30));
            // invoke() observes a response after async host delivery; query captured envelope directly.
            const expectedResponse = await expectedPromise;
            const current = await native(cancelSource);
            const responsePromise = current.invoke();
            await bounded(began, "native LX request did not begin");
            const actual = await bounded(responsePromise, "native abort callback did not complete");
            await bounded(ended, "aborted native HTTP socket stayed open");
            assert.equal(actual.url, expectedResponse.url);
        } finally { reference.close(); }
        console.log("LX mobile parity passed: actual pinned preload vs native adapter metadata, codecs, MD5/AES/RSA, quality admission, nested ekey and real HTTP cancellation.");
    } finally {
        await service.close();
        for (const socket of sockets) socket.destroy();
        await new Promise((resolve) => server.close(resolve));
        fs.rmSync(root, { recursive: true, force: true });
    }
}
if (require.main === module) main().catch((error) => { console.error(error); process.exitCode = 1; });
module.exports = { oracle };
