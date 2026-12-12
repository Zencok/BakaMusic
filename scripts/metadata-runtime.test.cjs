const assert = require("node:assert/strict");
const path = require("node:path");
const Module = require("node:module");
const originalLoad = Module._load;
const originalTimer = global.setTimeout;
const originalClear = global.clearTimeout;
const originalResources = Object.getOwnPropertyDescriptor(process, "resourcesPath");
const originalEnvironment = process.env.BAKA_AUDIO_RUNTIME_PATH;
const files = new Set();
const clients = [];
const requests = [];
let idle;
let failure;
Module._load = function (name, parent, isMain) {
    if (name === "fs" && parent?.filename.endsWith("taglib-native.ts")) return { existsSync: (file) => files.has(file) };
    if (name === "./audio-runtime-client" && parent?.filename.endsWith("taglib-native.ts")) return {
        audioRuntimePath: (root) => path.join(root, "runtime"),
        AudioRuntimeClient: class {
            constructor(executable, limits) { this.executable = executable; this.limits = limits; clients.push(this); }
            async call(method, params, timeout) {
                requests.push({ method, params, timeout });
                if (failure) throw failure;
                return method === "metadata.read" ? { title: "fixture", pictures: [{ format: "image/png", dataBase64: "AQID" }] } : null;
            }
            dispose() { this.disposed = true; }
        },
    };
    return originalLoad.call(this, name, parent, isMain);
};
global.setTimeout = (callback, delay) => { assert.equal(delay, 10000); idle = callback; return { unref() {} }; };
global.clearTimeout = () => {};
Object.defineProperty(process, "resourcesPath", { value: path.resolve("packaged-resources"), configurable: true });
const adapter = require("../src/common/taglib-native.ts");
Module._load = originalLoad;
async function run() {
    delete process.env.BAKA_AUDIO_RUNTIME_PATH;
    assert.throws(() => adapter.resolveMetadataRuntimePath(), /missing/);
    const development = path.resolve(__dirname, "../res/runtime");
    files.add(development);
    assert.equal(adapter.resolveMetadataRuntimePath(), development);
    const packaged = path.join(process.resourcesPath, "res", "runtime");
    files.add(packaged);
    assert.equal(adapter.resolveMetadataRuntimePath(), packaged);
    process.env.BAKA_AUDIO_RUNTIME_PATH = "explicit-runtime";
    assert.equal(adapter.resolveMetadataRuntimePath(), "explicit-runtime");
    const read = await adapter.readTags("fixture.mp3", { duration: false, skipCovers: true });
    assert.deepEqual(read.pictures[0].data, Buffer.from([1, 2, 3]));
    assert.deepEqual(requests.at(-1).params.options, { duration: false, skipCovers: true });
    assert.deepEqual(clients[0].limits, { requestBytes: 12 * 1024 * 1024, responseBytes: 12 * 1024 * 1024 });
    await adapter.writeTags("fixture.mp3", { lyrics: null, pictures: [{ data: Buffer.from([1, 2, 3]), mimeType: "image/png" }] });
    assert.deepEqual(requests.at(-1), { method: "metadata.write", params: { path: "fixture.mp3", tags: { lyrics: null, pictures: [{ dataBase64: "AQID", mimeType: "image/png" }] } }, timeout: 600000 });
    await adapter.writeTags("fixture.mp3", { title: "", pictures: [] });
    assert.equal(Object.hasOwn(requests.at(-1).params.tags, "lyrics"), false);
    assert.equal(requests.at(-1).params.tags.title, "");
    await assert.rejects(adapter.writeTags("fixture.mp3", { pictures: [{ data: Buffer.alloc(8 * 1024 * 1024 + 1) }] }), /8 MiB/);
    failure = new Error("metadata write failed");
    await assert.rejects(adapter.writeTags("fixture.mp3", { lyrics: "replacement" }), /metadata write failed/);
    failure = undefined;
    idle(); assert.equal(clients[0].disposed, true);
    process.env.BAKA_AUDIO_RUNTIME_PATH = "another-runtime";
    await adapter.readTags("fixture.mp3");
    assert.equal(clients.at(-1).executable, "another-runtime");
    idle();
}
run().then(() => console.log("metadata runtime adapter tests passed")).catch((error) => { console.error(error); process.exitCode = 1; }).finally(() => {
    global.setTimeout = originalTimer; global.clearTimeout = originalClear; Module._load = originalLoad;
    if (originalResources) Object.defineProperty(process, "resourcesPath", originalResources); else delete process.resourcesPath;
    if (originalEnvironment === undefined) delete process.env.BAKA_AUDIO_RUNTIME_PATH; else process.env.BAKA_AUDIO_RUNTIME_PATH = originalEnvironment;
});
