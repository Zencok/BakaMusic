const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { createHash } = require("node:crypto");
const { once } = require("node:events");
const ts = require("typescript");
const { load, PluginManager, app, handlers, downloads, taskRoot, config, logTypes } = require("./v2-registry.test.cjs");
const hints = load("src/shared/plugin-manager/hints.ts");
const hash = (value) => createHash("sha256").update(value).digest("hex");
function renderComponent(relative, mocks) {
    const module = { exports: {} };
    const source = ts.transpileModule(fs.readFileSync(path.join(__dirname, "..", relative), "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX, esModuleInterop: true },
    }).outputText;
    new Function("require", "module", "exports", source)((name) => {
        if (name === "react/jsx-runtime") return require(name);
        if (name === "react") return { useState: (value) => [typeof value === "function" ? value() : value, () => {}] };
        return mocks[name] ?? (() => undefined);
    }, module, module.exports);
    return module.exports.default;
}

async function main() {
    const manager = new PluginManager();
    const windowManager = { mainWindow: { isDestroyed: () => false, webContents: { send() {} } } };
    const expected = ["QQ: copy the shared playlist link", "H5: paste the URL or numeric playlist ID"];
    const manifest = { apiVersion: 2, id: "test.hints.qq", sourceId: "fixture", kind: "provider", name: "QQ Music", author: "Fixture", version: "1.0.0",
        capabilities: ["links.resolve", "collections.get", "collections.members"],
        hints: { importMusicSheet: ["  " + expected[0], expected[0], expected[1], "", 7], playMusicById: "  Track ID  " } };
    const code = `// @baka-provider 2\nmodule.exports={manifest:${JSON.stringify(manifest)},handlers:{links:{resolve:()=>null},collections:{get:()=>null,members:()=>({items:[],nextCursor:null})}}};`;
    let previousWindow;
    try {
        await manager.setup(windowManager);
        const url = "https://plugins.example/hints";
        downloads.set(url, code);
        await manager.installPluginFromRemoteUrl(url);
        const ipc = handlers.get("@shared/plugin-manager/load-all-plugins");
        await assert.rejects(ipc({ role: "lrc" }), /./, "metadata rejects renderers outside the main/MV allowlist");
        const delegates = structuredClone(await ipc({ role: "main" }));
        const delegate = delegates.find((plugin) => plugin.id === manifest.id);
        assert.deepEqual(delegate.hints.importMusicSheet, expected, "native inspect/load metadata survives the IPC delegate snapshot");
        assert.deepEqual(delegate.hints.playMusicById, ["Track ID"]);
        const callbacks = {};
        let bridge;
        load("src/shared/plugin-manager/preload.ts", {
            electron: { ipcRenderer: { on: (channel, callback) => { callbacks[channel] = callback; },
                invoke: (channel) => handlers.get(channel)({ role: "main" }) } },
            "@/preload/expose-in-main-world": (_name, value) => { bridge = value; },
            "./playback-log": logTypes,
        });
        previousWindow = global.window;
        global.window = { "@shared/plugin-manager": bridge };
        const Store = load("src/common/store.ts").default;
        class TestStore extends Store { useValue = () => this.getValue(); }
        const { default: facade, usePluginPlaybackLogs } = load("src/shared/plugin-manager/renderer.ts", {
            "@/common/store": TestStore,
            "@shared/app-config/renderer": { ...config, onConfigUpdate() {} },
            "@/common/media-util": {}, "@/hooks/useAppConfig": () => ({}),
            "@shared/logger/renderer": { logInfo() {} }, "./hints": hints,
            "./playback-log": logTypes,
        });
        await facade.setup();
        assert.deepEqual(facade.getPluginHints(facade.getPluginByHash(manifest.id), "importMusicSheet"), expected);
        assert.deepEqual(facade.getPluginHints(delegate, "links.resolve"), [], "capability names are not substituted for UI hint keys");
        assert.deepEqual(facade.getPluginHints({ hints: { importMusicSheet: " Single hint " } }, "importMusicSheet"), ["Single hint"]);
        for (const malformed of [null, 1, [], { importMusicSheet: {} }, { importMusicSheet: [false, null, " "] }]) {
            assert.deepEqual(facade.getPluginHints({ hints: malformed }, "importMusicSheet"), []);
        }
        const ImportSheet = renderComponent("src/renderer/components/Modal/templates/ImportMusicSheet/index.tsx", {
            "@shared/plugin-manager/renderer": facade,
            "react-router-dom": { useNavigate: () => () => {} },
            "react-i18next": { useTranslation: () => ({ t: (key) => key }) },
            "@/renderer/utils/user-perference": { getUserPreference: () => null },
        });
        const panelProps = ImportSheet({ plugins: [delegate] }).props;
        assert.equal(panelProps.hintMethod, "importMusicSheet");
        assert.deepEqual(panelProps.hints(delegate), [], "actual instructions replace generic guidance");
        assert.deepEqual(panelProps.hints({ ...delegate, hints: {} }), ["plugin.import_music_sheet_hint"]);
        const Panel = renderComponent("src/renderer/components/Modal/templates/PluginInputPanel/index.tsx", {
            "@shared/plugin-manager/hints": hints,
            "@/hooks/useMounted": () => ({ current: true }),
            "@/hooks/useHorizontalWheel": () => () => {},
            "../Base": Object.assign(() => {}, { Header: () => {} }),
        });
        const lines = [];
        const visit = (node) => {
            if (Array.isArray(node)) return node.forEach(visit);
            if (!node || typeof node !== "object") return;
            if (node.type === "li") lines.push(node.props.children);
            visit(node.props?.children);
        };
        visit(Panel(panelProps));
        assert.deepEqual(lines, expected, "the input panel renders every real QQ manifest instruction");

        const defer = () => { let resolve; const promise = new Promise((done) => { resolve = done; }); return { promise, resolve }; };
        const old = { id: "old", callId: "call", timestamp: 1, kind: "plugin", pluginHash: manifest.id,
            pluginName: "Fixture", platform: manifest.id, level: "info", phase: "request" };
        const duringClear = { ...old, id: "during-clear", timestamp: 2 };
        const duringLoad = { ...old, id: "during-load", timestamp: 3 };
        const staleRead = defer();
        const clearAck = defer();
        const snapshotRead = defer();
        const snapshotStarted = defer();
        let reads = 0;
        handlers.set("@shared/plugin-manager/load-playback-logs", () => {
            if (++reads === 1) return staleRead.promise;
            snapshotStarted.resolve();
            return snapshotRead.promise;
        });
        handlers.set("@shared/plugin-manager/clear-playback-logs", () => clearAck.promise);
        const emitLog = (entry) => callbacks["@shared/plugin-manager/playback-log-appended"]({}, entry);
        emitLog(old);
        const staleReload = facade.reloadPlaybackLogs();
        const clearing = facade.clearPlaybackLogs();
        emitLog(duringClear);
        clearAck.resolve();
        await snapshotStarted.promise;
        emitLog(duringLoad);
        snapshotRead.resolve([duringClear]);
        await clearing;
        assert.deepEqual(usePluginPlaybackLogs().map((entry) => entry.id), ["during-clear", "during-load"],
            "clear reconciles the authoritative snapshot and preserves entries emitted during disk clear and reload");
        staleRead.resolve([old]);
        await staleReload;
        assert.deepEqual(usePluginPlaybackLogs().map((entry) => entry.id), ["during-clear", "during-load"],
            "a refresh started before clear cannot resurrect deleted records");
        handlers.set("@shared/plugin-manager/load-playback-logs", () => [duringClear]);
        assert.deepEqual((await facade.reloadPlaybackLogs()).map((entry) => entry.id), ["during-clear", "during-load"],
            "ordinary refresh still merges recent live entries and deduplicates snapshot entries");

        const lxRoot = path.join(taskRoot, "bakamusic-lx-plugins");
        fs.mkdirSync(lxRoot, { recursive: true });
        const file = path.join(lxRoot, "failed.js");
        const source = "/** @name Failed LX */\nthrow new Error('fixture init failed')";
        fs.writeFileSync(file, source);
        fs.writeFileSync(file + ".integrity.json", JSON.stringify({ sha256: hash(source) }));
        await manager.loadAllPlugins();
        assert.equal(manager.registryState.retiredPlugins.find((entry) => entry.id === hash(file)).kind, "resolver");
        const remove = handlers.get("@shared/plugin-manager/remove-retired-plugin");
        await assert.rejects(remove({ role: "mv" }, hash(file)), /./);
        assert.equal(fs.existsSync(file), true);
        await remove({ role: "main" }, hash(file));
        assert.equal(fs.existsSync(file), false);
        assert.equal(fs.existsSync(file + ".integrity.json"), false);
        await manager.loadAllPlugins();
        assert.equal(manager.registryState.retiredPlugins.some((entry) => entry.id === hash(file)), false);
        console.log("plugin-hints: native manifest, IPC/preload/facade, rendered hints, live log clear/stale refresh and failed LX deletion passed");
    } finally {
        global.window = previousWindow;
        const child = manager.host.child;
        const stopped = child && child.exitCode === null ? once(child, "exit") : Promise.resolve();
        app.emit("before-quit"); await stopped;
        fs.rmSync(taskRoot, { recursive: true, force: true });
    }
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
