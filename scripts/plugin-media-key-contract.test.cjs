const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const Module = require("node:module");
const ts = require("typescript");

const root = path.resolve(__dirname, "..");
const calls = [];
let registration = "http://127.0.0.1:12345/m/session";
const services = Object.fromEntries(["registerMflacStream", "registerLunaStream"].map((name) => [
    name, async (...args) => { calls.push([name, ...args]); return registration; },
]));
const filename = path.join(root, "src/shared/plugin-manager/main/plugin-methods.ts");
const loaded = new Module(filename, module);
const stubs = {
    "@/common/media-util": { getDeclaredQualityKeys: () => [], getInternalData: () => undefined },
    "@/common/file-util": {},
    "./lyric-decrypt": {},
    "@shared/service-manager/main": services,
    "@shared/ipc-security/main": {},
    "./internal-plugins/local-file-access": {},
};
loaded.require = (name) => Object.hasOwn(stubs, name) ? stubs[name] : require(name);
loaded._compile(ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true },
}).outputText, filename);
const methods = new loaded.exports.default({ id: "fixture" });
const url = "https://media.example/audio.mflac";
const cek = "0123456789aBcDeF0123456789abcdef";
// Synthetic V2 wrapper with a 400-byte decoded key; deliberately longer than 704 characters.
const longV2Vector = {"input":"UVFNdXNpYyBFbmNWMixLZXk6e2PNEE3dByQgzzSeCznA2plUW2H1yBAslejZUmL1Tx54OkwId6g+vkdXDutUf+KEeN7mjxCzQA5pJWbTZVri1y7F1Ppv4EWaPzJWUkEr1yuQhTva0qSwKVHm2DCUOHt6PfybHjsFKS3TgWUsGpstOpq8kMeNz3hHgthO5n0LHuR+EDautJc3CCxQmNXykFhTRQftw29dhINyioAv7arsZe7JFYqmneVJocMCt5UbJKthkI5X3VstlMcWrdoZ2ZttQ6KSrqM255HP2jsgpumDKbfJEXaUtBVswRjXcmDO8MgzcBeQluwhOUEJySD574aFtWRnAvcE4K5BK0nQCsfCEUFsIdXjs++4mAbAoV1W0G1dQDkhD62t+l5SvMEFyENuBai1cvUqpNoIPnuV6pIA1Uu/W/S8I1u9aknRKIzeZhXUrJ+IPjyPQwCuG3i1Y01M2VScj5VmwEdOcy0NYGTNrbZHYsrrciDXhkmgETyiQml8qoox/UCRdJH3Gsjz68E87v9nRYwhlJA1O1O022BnsrxjtDyNYDS1+bFVIEYK/8vQnxOM3zjtDahv4YiocMW82TuNG/Uf3Eq+dzVnE6nlCezCz1ckMyZePMxELnbnzFpfKBtELyck8mbPhwTYsRXw9bm109N00/fecvs731LovNz8cC3A5tB0xDolSY3dOT69SXo0PvH9Ty3s8jEfKgw4AHRfmyqDMjruljSpEXgrCNY+fHqE5910QAZATZ06+ZI66ujM1sI12mHbp3p3nHR2gDmiL6ArwTM=","out":"16c87097489f01256d51712259a59eb0e4b0509a3370f680a99b63009222bcf2b7dad981110c481300109d7d9033aabba1c1a02f60e2898204c9655a790e5dec4d5f29d02745e13211a38e030ffed1c3feef3c4af095b7d58c0a02d07421791c2d62cfd0863098d5cc3830e376a7fa31dc0829803d2210b9d3c402222ddc8d8094f477f9af04db04d1b49202d4d0a546cdf088ef117ae05590df146818dee3d5d5e7c2f1f2638b4c309d72bc5dec5a6b0e0faf9758c4514eddd9350c7b095df0f20d31071eeca9606e01f3a70a7d4d8158d5131ee2e3962adca2a8dd9b9087ba0b11897eb61eae48e56f2fe72724a8689db1814ac91c35bed05c6e157337aec9ee7db53a541a9807c692cbc5653e7028df25732f0494231d55a38626a84be916e903d636f77478b8596757ba3d59451e32c8ab6681769ef98682acf91bc7e647908fb662e6050ac8b74910a9751f3306513db8e0b1beb392a15be295b64cb33c453da5545bc1a1b4a29f5c42a972bed5439d446d026bd49903dd380459878f1cd9427e524cfb90f722f779b568771561"};
const resolve = (source) => methods.invoke("media.resolve", { entity: { id: "fixture" } }, async () => source);

function proxyHarness(decrypt) {
    let onMessage;
    const replies = [];
    const keys = [];
    const decoded = [];
    const sessions = new Map();
    const native = {
        decryptEKey(key) { keys.push(key); return decrypt(key); },
        createDecoder(key) { decoded.push(key); return {}; },
    };
    const server = {
        listen(_port, _host, callback) { callback(); },
        address: () => ({ port: 12345 }),
        on() {},
    };
    const serviceStubs = {
        http: { createServer: () => server },
        "./service-ipc.cjs": { onMessage: (handler) => { onMessage = handler; }, send: (reply) => replies.push(reply) },
        "./proxy-common.cjs": { createSessionStore: () => sessions, assertSafeTargetUrl: async () => {} },
    };
    vm.runInNewContext(fs.readFileSync(path.join(root, "res/.service/mflac-proxy.cjs"), "utf8"), {
        require: (name) => name.endsWith("qmc2.node") ? native : Object.hasOwn(serviceStubs, name) ? serviceStubs[name] : require(name),
        __dirname: path.join(root, "res/.service"), Buffer,
        console: { log() {} }, process: { env: {}, once() {} },
        setInterval: () => ({ unref() {} }),
    });
    return {
        keys, decoded,
        async register(ekey) {
            await onMessage({ type: "register", requestId: "fixture", src: url, ekey });
            return replies.at(-1);
        },
    };
}

async function run() {
    const headers = { Referer: "https://media.example/" };
    const ordinary = await resolve({ url, headers });
    assert.equal(ordinary.url, url);
    assert.deepEqual(ordinary.headers, headers);
    assert.equal(calls.length, 0);

    for (const source of [
        { url, ekey: "  original-wrapper  ", cek, headers },
        { url, ekey: "x".repeat(16384), cek: "invalid", headers },
        { url, cek: ` ${cek}\n`, headers },
    ]) {
        calls.length = 0;
        const output = await resolve(source);
        const isQmc = source.ekey !== undefined;
        assert.equal(output.url, registration + (isQmc ? ".flac" : ".m4a"));
        assert.equal(output.headers, undefined);
        assert.equal(Object.hasOwn(output, "ekey"), false);
        assert.equal(Object.hasOwn(output, "cek"), false);
        assert.deepEqual(calls, [[isQmc ? "registerMflacStream" : "registerLunaStream", url,
            (isQmc ? source.ekey : source.cek).trim(), headers]]);
    }

    for (const ekey of ["", " \n ", "非ASCII", "x".repeat(16385), null, 42, {}]) {
        calls.length = 0;
        await assert.rejects(resolve({ url, ekey, cek }), /Invalid QMC ekey/);
        assert.equal(calls.length, 0, "invalid ekey must never fall back to cek");
    }
    for (const invalidCek of ["", " ", "0x" + cek, "x".repeat(32), cek.slice(1), cek + "0", null, 42, {}]) {
        calls.length = 0;
        await assert.rejects(resolve({ url, cek: invalidCek }), /Invalid CENC key/);
        assert.equal(calls.length, 0);
    }
    registration = null;
    for (const source of [{ url, ekey: "original-wrapper", cek }, { url, cek }]) {
        calls.length = 0;
        await assert.rejects(resolve(source), /Failed to register encrypted media stream/);
        assert.equal(calls.length, 1);
    }

    const long = "wrapper" + "x".repeat(704);
    const expectedKey = Buffer.from("synthetic-decoded-key");
    const intact = proxyHarness(() => expectedKey);
    assert.equal((await intact.register(` ${long} `)).type, "registered");
    assert.deepEqual(intact.keys, [long], "valid long wrappers must stay intact");
    assert.deepEqual(intact.decoded, [expectedKey]);
    for (const failure of [() => null, () => Buffer.alloc(0), () => { throw new Error("invalid wrapper"); }]) {
        const fallback = proxyHarness((key) => key === long ? failure() : expectedKey);
        assert.equal((await fallback.register(long)).type, "registered");
        assert.deepEqual(fallback.keys, [long, long.slice(-704)]);
    }
    const failed = proxyHarness(() => null);
    assert.equal((await failed.register(long)).type, "error");
    assert.equal(failed.decoded.length, 0);
    const short = proxyHarness(() => null);
    assert.equal((await short.register("x".repeat(704))).type, "error");
    assert.equal(short.keys.length, 1);
    for (const invalid of ["", " \n", "非ASCII", "x".repeat(16385)]) {
        const rejected = proxyHarness(() => expectedKey);
        assert.equal((await rejected.register(invalid)).type, "error");
        assert.equal(rejected.keys.length, 0);
    }
    let realNative;
    try {
        realNative = require("../res/.service/native/qmc2.node");
    } catch {
        console.log("Native QMC2 crypto vector skipped: binary is unavailable for this runtime");
    }
    if (realNative) {
        const nativeProxy = proxyHarness((key) => realNative.decryptEKey(key));
        assert.equal((await nativeProxy.register(longV2Vector.input)).type, "registered");
        assert.deepEqual(nativeProxy.keys, [longV2Vector.input]);
        assert.deepEqual(nativeProxy.decoded, [Buffer.from(longV2Vector.out, "hex")]);
    }
    console.log("Plugin media key contract and proxy fallback tests passed");
}

run().catch((error) => { console.error(error); process.exitCode = 1; });
