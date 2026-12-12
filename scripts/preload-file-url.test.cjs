/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { fileURLToPath } = require("node:url");
const ts = require("typescript");

const channel = "@shared/utils/fs-file-url-to-path";
const compiled = new Map();

function loadTypeScript(relativePath, dependencies) {
    if (!compiled.has(relativePath)) {
        compiled.set(relativePath, ts.transpileModule(
            fs.readFileSync(path.join(__dirname, "..", relativePath), "utf8"),
            { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true } },
        ).outputText);
    }
    const module = { exports: {} };
    vm.runInNewContext(compiled.get(relativePath), {
        module,
        exports: module.exports,
        require(name) {
            assert.ok(Object.hasOwn(dependencies, name), `Unexpected dependency: ${name}`);
            return dependencies[name];
        },
        URL,
        Buffer,
        process,
        Error,
    }, { filename: relativePath });
    return module.exports;
}

function createBridge(windows) {
    const handlers = new Map();
    const mainFrame = {};
    const sender = { id: 1, mainFrame, isDestroyed: () => false };
    const owner = { webContents: sender, isDestroyed: () => false };
    const electron = {
        app: {},
        BrowserWindow: { fromWebContents: (candidate) => candidate === sender ? owner : null },
        ipcMain: { on: (name, callback) => handlers.set(name, callback), handle: () => undefined },
    };
    let fileSystemCalls = 0;
    let pathGrants = 0;
    let conversions = 0;
    const forbiddenFs = new Proxy({}, {
        get(_target, key) {
            if (key === "__esModule") return false;
            fileSystemCalls++;
            throw new Error(`Unexpected filesystem operation: ${String(key)}`);
        },
    });
    const security = loadTypeScript("src/shared/ipc-security/main.ts", {
        electron, fs: forbiddenFs, path,
    });
    security.setupIpcSecurity({ mainWindow: owner });
    security.grantPathAccess = () => {
        pathGrants++;
    };
    const utils = loadTypeScript("src/shared/utils/main.ts", {
        electron,
        "fs/promises": forbiddenFs,
        fs: forbiddenFs,
        path,
        url: {
            fileURLToPath(value) {
                conversions++;
                return fileURLToPath(value, { windows });
            },
        },
        "@/common/constant": {},
        axios: {},
        "compare-versions": {},
        "stream/promises": {},
        "@shared/app-config/main": {},
        "@shared/window-effects/main": {},
        "@shared/ipc-security/main": security,
    }).default;
    utils.setupFsUtil();
    function request(value, eventOverrides = {}) {
        const event = { sender, senderFrame: mainFrame, ...eventOverrides };
        assert.doesNotThrow(() => handlers.get(channel)(event, value));
        assert.ok(event.returnValue, "Synchronous requests must always receive a reply");
        return JSON.parse(JSON.stringify(event.returnValue));
    }
    return {
        request,
        sender,
        owner,
        counts: () => ({ fileSystemCalls, pathGrants, conversions }),
    };
}

for (const windows of [true, false]) {
    const bridge = createBridge(windows);
    const urls = [
        "file:///C:/Music/song.mp3",
        "file:///C:/Music/%E9%9B%AA%20%23%25.mp3?ignored#fragment",
        "file://localhost/C:/Music/song.mp3",
        "file://server/share/song.mp3",
        "file://xn--fiqs8s/share/%E9%9B%AA.mp3",
        "file:///tmp/music.mp3",
        "file:///C:/Music/a%5Cb.mp3",
        "file:///C:/Music/a%2Fb.mp3",
        "file:///C:/Music/%",
        "file:///C:/Music/%E0%A4.mp3",
    ];
    for (const value of urls) {
        let expected;
        try {
            expected = { ok: true, path: fileURLToPath(value, { windows }) };
        } catch (error) {
            expected = { ok: false, error: error.message.slice(0, 512) };
        }
        assert.deepEqual(bridge.request(value), expected, `${windows ? "Windows" : "POSIX"}: ${value}`);
    }
    for (const value of [null, undefined, {}, 1, "", "https://example.com/music.mp3", "C:\\Music\\song.mp3", `file:///C:/${"a".repeat(32768)}`]) {
        const result = bridge.request(value);
        assert.equal(result.ok, false);
        assert.equal(typeof result.error, "string");
    }
    const boundedUrl = `file:///C:/${"a".repeat(32768 - "file:///C:/".length)}`;
    assert.equal(bridge.request(boundedUrl).ok, true);
    const beforeDenied = bridge.counts().conversions;
    for (const event of [
        { sender: { id: 99, isDestroyed: () => false } },
        { senderFrame: {} },
        { senderFrame: null },
        { sender: { ...bridge.sender, isDestroyed: () => true } },
    ]) {
        assert.equal(bridge.request("file:///C:/Music/song.mp3", event).ok, false);
    }
    bridge.owner.isDestroyed = () => true;
    assert.equal(bridge.request("file:///C:/Music/song.mp3").ok, false);
    assert.equal(bridge.counts().conversions, beforeDenied);
    assert.equal(bridge.counts().fileSystemCalls, 0);
    assert.equal(bridge.counts().pathGrants, 0);
}

const bridge = createBridge(process.platform === "win32");
const localMedia = loadTypeScript("src/shared/local-media/common.ts", {});
let exposed;
let syncRequests = 0;
let overrideReply;
loadTypeScript("src/shared/utils/preload.ts", {
    electron: {
        ipcRenderer: {
            sendSync(name, value) {
                syncRequests++;
                assert.equal(name, channel);
                return overrideReply === undefined ? bridge.request(value) : overrideReply;
            },
        },
    },
    "@/preload/expose-in-main-world": (name, value) => {
        assert.equal(name, "@shared/utils");
        exposed = value;
    },
    "@shared/local-media/common": localMedia,
});
const rawPath = "C:\\Music\\雪 #%.mp3";
assert.equal(localMedia.parseLocalMediaUrl(exposed.fs.addFileScheme(rawPath)), rawPath);
const mediaUrl = localMedia.createLocalMediaUrl(rawPath);
assert.equal(exposed.fs.addFileScheme(mediaUrl), mediaUrl);
assert.equal(syncRequests, 0);
const fileUrl = "file:///C:/Music/%E9%9B%AA%20%23%25.mp3";
assert.equal(localMedia.parseLocalMediaUrl(exposed.fs.addFileScheme(fileUrl)), fileURLToPath(fileUrl));
assert.equal(syncRequests, 1);
assert.throws(() => exposed.fs.addFileScheme("file:///C:/Music/a%2Fb.mp3"));
assert.throws(() => exposed.fs.addFileScheme("file:///C:/Music/%"));
overrideReply = { ok: false, error: "Conversion denied" };
assert.throws(() => exposed.fs.addFileScheme(fileUrl), /Conversion denied/);
overrideReply = null;
assert.throws(() => exposed.fs.addFileScheme(fileUrl), /File URL conversion failed/);
overrideReply = { ok: true };
assert.throws(() => exposed.fs.addFileScheme(fileUrl), /File URL conversion failed/);
assert.equal(bridge.counts().fileSystemCalls, 0);
assert.equal(bridge.counts().pathGrants, 0);
process.stdout.write("Sandbox preload file URL conversion tests passed\n");
