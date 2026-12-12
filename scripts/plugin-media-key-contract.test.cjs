const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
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
const resolve = (source) => methods.invoke("media.resolve", { entity: { id: "fixture" } }, async () => source);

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

    // Algorithm and wrapped-key fallback vectors run in the Rust crypto/proxy tests.
    console.log("Plugin media key contract tests passed");
}

run().catch((error) => { console.error(error); process.exitCode = 1; });
