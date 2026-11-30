const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const crypto = require("node:crypto");
const zlib = require("node:zlib");
const adapter = fs.readFileSync(path.join(__dirname, "../plugin-runtime/src/lx_v2_adapter.js"), "utf8");
const initialized = "lx.on('request',({source})=>'https://fixture.invalid/'+source);lx.send('inited',{sources:{tx:{type:'music',actions:['musicUrl'],qualitys:['master','128k','bad','128k','flac']},git:{type:'music',actions:['musicUrl'],qualitys:['flac','hires']},local:{type:'music',actions:['musicUrl'],qualitys:[]}}});";
function fixture(original = initialized) {
    const timers = new Map();
    const scheduled = [];
    const logs = [];
    const requests = [];
    let sequence = 0;
    let clock = 0;
    const desktopUserAgent = `Needle/3.2.0 (Node.js ${process.version}; ${process.platform} ${process.arch})`;
    const context = vm.createContext({ URL, __baka: { lx_user_agent: desktopUserAgent },
        setTimeout(callback, delay) { const id = ++sequence; scheduled.push(delay); timers.set(id, { callback, at: clock + delay }); return id; },
        clearTimeout(id) { timers.delete(id); },
    });
    const sdk = {
        settings: { fixture: "token" },
        bytes: {
            encode: (value, encoding) => Buffer.from(value, encoding).toString("hex"),
            decode: (value, encoding) => Buffer.from(value, "hex").toString(encoding),
            compress: (value) => zlib.deflateSync(Buffer.from(value, "hex")).toString("hex"),
            decompress: (value) => zlib.inflateSync(Buffer.from(value, "hex")).toString("hex"),
        },
        crypto: {
            randomBytes: (size) => Buffer.alloc(size, 1).toString("hex"),
            hash: (kind, hex) => crypto.createHash(kind).update(Buffer.from(hex, "hex")).digest("hex"),
            aesEncrypt: ({ mode, keyHex, ivHex, dataHex }) => {
                const key = Buffer.from(keyHex, "hex");
                const cipher = crypto.createCipheriv(`aes-${key.length * 8}-${mode}`, key, mode === "cbc" ? Buffer.from(ivHex, "hex") : null);
                return Buffer.concat([cipher.update(Buffer.from(dataHex, "hex")), cipher.final()]).toString("hex");
            },
        },
        log: Object.fromEntries(["info", "debug", "warn", "error"].map((level) => [level, (...values) => logs.push({ level, values })])),
        http: { start(options) {
            let resolve;
            let reject;
            const promise = new Promise((success, failure) => { resolve = success; reject = failure; });
            const request = { options, resolve, reject, aborts: 0 };
            requests.push(request);
            return { promise, abort() { request.aborts++; reject(vm.runInContext("new Error('aborted')", context)); } };
        } },
    };
    vm.runInContext(adapter, context);
    context.original = original;
    context.sdk = sdk;
    const resolve = vm.runInContext("createLegacyLxAdapter(original,{name:'Fixture',author:'Author',version:'1.2.3',description:'Desc',homepage:'https://fixture.invalid'})", context);
    return { context, sdk, resolve, logs, requests, scheduled,
        run: (source) => vm.runInContext(source, context),
        async init() { return resolve({ __bakaLxInitialize: true }, sdk); },
        advance(ms) {
            const end = clock + ms;
            while (true) {
                const next = [...timers].sort((left, right) => left[1].at - right[1].at).find(([, timer]) => timer.at <= end);
                if (!next) break;
                clock = next[1].at; timers.delete(next[0]); next[1].callback();
            }
            clock = end;
        },
    };
}
const plain = (value) => JSON.parse(JSON.stringify(value));
const flush = async () => { for (let index = 0; index < 8; index++) await Promise.resolve(); };

async function main() {
    const f = fixture();
    const snapshot = await f.init();
    assert.deepEqual(plain(snapshot.sources), { tx: { qualities: ["128k", "flac", "master"] }, git: { qualities: ["flac"] }, local: { qualities: [] } });
    assert.deepEqual(plain(f.run("[lx.env,lx.version,lx.currentScriptInfo.name,lx.currentScriptInfo.rawScript===original,Object.isFrozen(lx.utils.crypto),env.fixture]")), ["desktop", "2.0.0", "Fixture", true, true, "token"]);
    assert.equal(f.run("Function('return this')()===globalThis && (0,eval)('globalThis')===globalThis"), true, "packed scripts retain explicitly supported dynamic globals");
    assert.equal(f.run("Buffer.from('😀').toString('hex')"), "f09f9880", "Buffer retains standard UTF-8 independently of LX's UTF-16-unit codec");
    assert.deepEqual(plain(f.run("Array.from(lx.utils.buffer.from('😀'))")), [237, 160, 189, 237, 184, 128]);
    assert.equal(f.run("lx.utils.buffer.bufToString([255,128,65],'base64')"), "74CB");
    assert.equal(f.run("lx.utils.buffer.from('Y R==\\n','base64').toString('hex')"), "61", "Android base64 skips whitespace and ignores unused pad bits");
    assert.throws(() => f.run("lx.utils.buffer.from(new Uint8Array([1]))"), /Unsupported input type/);
    assert.throws(() => f.run("lx.utils.buffer.from('A===','base64')"), /Invalid base64/);
    assert.equal(f.run("lx.utils.crypto.md5('音乐😀 + %')"), crypto.createHash("md5").update("音乐😀 + %").digest("hex"));
    assert.throws(() => f.run("lx.utils.crypto.md5('\\ud800')"), /URI malformed/);
    const publicKey = fs.readFileSync(path.join(__dirname, "fixtures/lx-mobile/rsa-public.pem"), "utf8");
    f.context.publicKey = publicKey;
    const key = crypto.createPublicKey(publicKey);
    const padded = Buffer.alloc(key.asymmetricKeyDetails.modulusLength / 8); padded.set([1, 2, 3], padded.length - 3);
    const encrypted = crypto.publicEncrypt({ key, padding: crypto.constants.RSA_NO_PADDING }, padded).toString("hex");
    assert.equal(f.run("lx.utils.crypto.rsaEncrypt([1,2,3],publicKey).toString('hex')"), encrypted);
    f.context.bareKey = key.export({ type: "pkcs1", format: "pem" }).toString();
    assert.equal(f.run("lx.utils.crypto.rsaEncrypt([1,2,3],bareKey).length"), 0, "Java X509EncodedKeySpec rejects bare PKCS#1 public keys");
    for (const size of [16, 24, 32]) {
        const cipher = crypto.createCipheriv(`aes-${size * 8}-cbc`, Buffer.alloc(size, 65), Buffer.from([1, 2, ...Array(14).fill(0)]));
        const expected = Buffer.concat([cipher.update("fixture"), cipher.final()]).toString("hex");
        assert.equal(f.run(`lx.utils.crypto.aesEncrypt('fixture','aes-128-cbc','A'.repeat(${size}),[1,2]).toString('hex')`), expected);
    }
    assert.equal(f.run("lx.utils.crypto.aesEncrypt('fixture','aes-128-ecb',[1],null).length"), 0);
    assert.equal(f.run("lx.utils.crypto.randomBytes(8).length"), 8);
    assert.equal(await f.run("lx.utils.zlib.deflate(Buffer.from('fixture')).then(x=>lx.utils.zlib.inflate(x)).then(x=>x.toString())"), "fixture");
    for (const [expression, message] of [
        ["lx.send('unknown')", "The event is not supported: unknown"],
        ["lx.send('request')", "Unknown event name: request"],
        ["lx.on('inited',()=>{})", "The event is not supported: inited"],
        ["lx.send('inited',{})", "Script is inited"],
    ]) await assert.rejects(f.run(expression), (error) => error.message === message);
    await f.run("lx.send('updateAlert',{log:'x'.repeat(1100),updateUrl:'file:///not-opened'})");
    assert.ok(f.logs.some(({ values }) => values[0].includes("x".repeat(1024) + "...")));
    assert.ok(f.logs.every(({ values }) => !values.join(" ").includes("file:///")));
    await assert.rejects(f.run("lx.send('updateAlert',{log:'again'})"), /only be called once/);
    const invalidNotice = fixture(); await invalidNotice.init();
    await assert.rejects(invalidNotice.run("lx.send('updateAlert',{})"), /log is required/);
    await assert.rejects(invalidNotice.run("lx.send('updateAlert',{log:'retry'})"), /only be called once/);
    const invalidInit = fixture("lx.on('request',()=>Promise.resolve('https://fixture.invalid'));lx.send('inited',null).then(()=>globalThis.initSendResolved=true);");
    await assert.rejects(invalidInit.init(), /Missing required parameter init info/);
    await flush(); assert.equal(invalidInit.run("initSendResolved"), true);
    const noInit = fixture("lx.on('request',()=>Promise.resolve('https://fixture.invalid'));");
    const waiting = assert.rejects(noInit.init(), /initialization timed out before inited/);
    noInit.advance(60000); await flush(); noInit.advance(5000); await waiting;

    for (const source of ["git", "local"]) {
        const result = await f.resolve({ quality: source === "local" ? null : "flac", context: { protocol: "lx", source, musicInfo: {} } }, f.sdk);
        assert.equal(result.url, "https://fixture.invalid/" + source);
    }
    const wrongType = fixture("lx.on('request',()=>Promise.resolve('https://fixture.invalid'));lx.send('inited',{sources:{tx:{actions:['musicUrl'],qualitys:['128k']}}});");
    await assert.rejects(wrongType.init(), /no musicUrl sources/, "missing music type must not register an LX source");
    const mediaRequest = { quality: "128k", context: { protocol: "lx", source: "qq", musicInfo: {} } };
    const ekey = "e".repeat(40), cek = "1a".repeat(16);
    for (const payload of [
        { data: { url: "https://fixture.invalid/a.mflac", eKey: ekey, cek, type: "flac" }, format: "mflac" },
        { data: { url: "https://fixture.invalid/b.mgg", extra: { ekey } }, format: "mgg" },
        { url: "https://fixture.invalid/c.mflac", extra: { eKey: ekey }, quality: "flac" },
    ]) {
        const media = fixture(`lx.on('request',async()=>(${JSON.stringify(payload)}));${initialized.slice(initialized.indexOf("lx.send"))}`);
        const result = await media.resolve(mediaRequest, media.sdk);
        assert.equal(result.ekey, ekey);
        if (payload.data?.cek) assert.equal(result.cek, cek, "native clear-encryption key fields survive nested media results");
        if (payload.format) assert.equal(result.format, payload.format);
    }
    f.run("globalThis.fired=[];globalThis.timerId=setTimeout((x)=>fired.push(x),67500,'long');");
    f.advance(60000); assert.deepEqual(plain(f.run("fired")), []);
    f.advance(7499); assert.deepEqual(plain(f.run("fired")), []);
    f.advance(1); assert.deepEqual(plain(f.run("fired")), ["long"]);
    assert.ok(f.scheduled.includes(7500), "long timers reschedule the remainder instead of firing at 60s");
    for (const source of ["setTimeout('code',1)", "setTimeout(()=>{},-1)", "setTimeout(()=>{},'1')"]) assert.throws(() => f.run(source));
    f.run("setTimeout(()=>fired.push('cancelled'),100);clearTimeout(timerId+1)");
    f.advance(100); assert.deepEqual(plain(f.run("fired")), ["long"]);

    f.run("globalThis.httpResult=null;lx.request('https://fixture.invalid/test',{method:'post',body:'hello'},(err,response,body)=>httpResult={err,response,body})");
    const request = f.requests.at(-1);
    assert.equal(request.options.timeoutMs, 13000);
    assert.equal(request.options.body, '"hello"');
    assert.equal(request.options.headers.Accept, "application/json");
    assert.equal(request.options.headers["User-Agent"], `Needle/3.2.0 (Node.js ${process.version}; ${process.platform} ${process.arch})`);
    for (const name of ["User-Agent", "user-agent", "uSeR-aGeNt"]) {
        f.run(`lx.request('https://fixture.invalid/custom-agent',{headers:{${JSON.stringify(name)}:'Script-Agent/1.0'}},()=>{})`);
        const headers = f.requests.at(-1).options.headers;
        assert.deepEqual(Object.keys(headers).filter(key => key.toLowerCase() === "user-agent"), [name]);
        assert.equal(headers[name], "Script-Agent/1.0");
    }
    assert.equal(request.options.headers["Content-Type"], "application/json");
    request.resolve({ status: 418, statusMessage: "Teapot", headers: { fixture: "yes" }, body: Buffer.from('{"value":1}').toString("hex") });
    await flush();
    assert.deepEqual(plain(f.run("httpResult")), { err: null, response: { statusCode: 418, statusMessage: "Teapot", headers: { fixture: "yes" }, body: { value: 1 } }, body: { value: 1 } });
    f.run("lx.request('https://fixture.invalid/binary',{binary:true},(error,response,body)=>httpResult={response,body})");
    f.requests.at(-1).resolve({ status: 200, headers: {}, body: "00ff80" }); await flush();
    assert.deepEqual(plain(f.run("httpResult.body")), { type: "Buffer", data: [0, 255, 128] });
    assert.deepEqual(plain(f.run("Object.keys(httpResult.response)")), ["statusCode", "statusMessage", "headers", "body"]);
    f.run("globalThis.abortCalls=[];globalThis.abort=lx.request('https://fixture.invalid/abort',{},(error,response,body)=>abortCalls.push([error.message,response,body]));abort();abort();");
    await flush();
    assert.equal(f.requests.at(-1).aborts, 1);
    assert.deepEqual(plain(f.run("abortCalls")), [["aborted", null, null]], "abort settles the callback once rather than suppressing it");
    console.log("lx-mobile-adapter-semantics: events, metadata, qualities, Buffer/mobile codecs and crypto, zlib, long timers/watchdog, HTTP shapes and real abort delegation passed");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
