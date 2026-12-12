/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const managerSource = fs.readFileSync(path.join(
    __dirname,
    "../src/shared/service-manager/main.ts",
), "utf8");
// Registration failures must leave already playing streams alive. A transport
// failure clears the trust anchor, and a later success establishes the new port.
async function testRuntimeRegistration() {
    const Module = require("node:module");
    const ts = require("typescript");
    const instances = [];
    const handlers = new Map();
    class Runtime {
        constructor(_executable, _limits, onFailure) {
            this.onFailure = onFailure;
            this.disposed = false;
            this.failure = null;
            this.response = { localUrl: `http://127.0.0.1:12345/m/${"a".repeat(32)}`, host: "http://127.0.0.1:12345" };
            instances.push(this);
        }
        async call(method, params) {
            assert.equal(method, "encrypted_media.register");
            this.params = params;
            if (this.failure) throw this.failure;
            return this.response;
        }
        dispose() {
            this.disposed = true; this.onFailure?.(new Error("disposed"));
        }
    }
    function load(source, filename, stubs) {
        const loaded = new Module(filename, module);
        loaded.require = (name) => Object.hasOwn(stubs, name) ? stubs[name] : require(name);
        loaded._compile(ts.transpileModule(source, { compilerOptions: {
            module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true,
        } }).outputText, filename);
        return loaded.exports;
    }
    const commonFile = path.join(__dirname, "../src/shared/service-manager/common.ts");
    const common = load(fs.readFileSync(commonFile,"utf8"), commonFile, {});
    const managerFile = path.join(__dirname, "../src/shared/service-manager/main.ts");
    const manager = load(managerSource, managerFile, {
        electron: { app: { on() {
            return undefined;
        } }, ipcMain: { handle: (name, handler) => handlers.set(name, handler) } },
        "@/common/audio-runtime-client": { AudioRuntimeClient: Runtime, audioRuntimePath: () => "runtime" },
        "@/common/get-resource-path": () => "resources",
        "@shared/service-manager/common": common,
        "@shared/ipc-security/main": { assertIpcSender() {
            return undefined;
        }, assertUrl() {
            return undefined;
        }, assertString() {
            return undefined;
        }, assertIpcPayload() {
            return undefined;
        }, assertPlainObject() {
            return undefined;
        } },
    }).default;
    const changes = [];
    manager.setup({ mainWindow: { isDestroyed: () => false, webContents: { send: (...args) => changes.push(args) } } });
    const registered = await manager.registerMflacStream("https://media.example/file", "key", { Cookie: "a=b" });
    const runtime = instances[0];
    assert.deepEqual(runtime.params, { kind: "qmc", src: "https://media.example/file", key: "key", headers: { Cookie: "a=b" } });
    assert.equal(manager.resolveManagedMediaProxyUrl(registered + ".flac"), registered + ".flac");
    assert.equal(manager.resolveManagedMediaProxyUrl(registered.replace(":12345", ":12346")), null);
    runtime.failure = new Error("Invalid CENC layout");
    await assert.rejects(manager.registerLunaStream("https://media.example/file", "key"), /Invalid CENC layout/);
    assert.equal(runtime.disposed, false);
    assert.equal(manager.resolveManagedMediaProxyUrl(registered), registered);
    runtime.onFailure(new Error("runtime exited"));
    assert.equal(manager.resolveManagedMediaProxyUrl(registered), null);
    runtime.failure = null;
    runtime.response = { localUrl: registered.replace(":12345", ":12346"), host: "http://127.0.0.1:12346" };
    await manager.registerMflacStream("https://media.example/file", "key");
    assert.equal(manager.resolveManagedMediaProxyUrl(registered), null);
    assert.equal(manager.resolveManagedMediaProxyUrl(runtime.response.localUrl), runtime.response.localUrl);
    runtime.response = { localUrl: "http://evil.example/m/" + "a".repeat(32), host: "http://evil.example" };
    await assert.rejects(manager.registerMflacStream("https://media.example/file", "key"), /Invalid encrypted media runtime endpoint/);
    manager.stopService(common.ServiceName.MflacProxy);
    assert.equal(runtime.disposed, true);
    assert.equal(manager.resolveManagedMediaProxyUrl(registered), null);
    assert(changes.length > 0);
    assert(handlers.has("@shared/service-manager/luna-proxy/register-stream"));
}
testRuntimeRegistration().then(() => {
    console.log("service-manager: all assertions passed");
}).catch((error) => {
    console.error(error); process.exitCode = 1;
});
