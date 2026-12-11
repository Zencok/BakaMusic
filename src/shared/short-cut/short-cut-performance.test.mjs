import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

function fixture() {
    const keys = Array.from({ length: 8 }, (_, i) => `key-${i}`);
    const config = {
        "shortCut.enableLocal": true,
        "shortCut.shortcuts": Object.fromEntries(keys.map((key, i) => [key, { local: ["ctrl", `${i}`], global: ["alt", `${i}`] }])),
    };
    const writes = [];
    const bindings = new Map();
    const commands = [];
    const hotkeys = (binding, scope, callback) => bindings.set(callback, { binding, scope });
    hotkeys.filter = () => true;
    hotkeys.unbind = (binding, scope, callback) => {
        assert.deepEqual(bindings.get(callback), { binding, scope });
        bindings.delete(callback);
    };
    const exports = {};
    vm.runInNewContext(ts.transpileModule(
        readFileSync(new URL("./renderer.ts", import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS } },
    ).outputText, {
        exports,
        window: { "@shared/short-cut": {} },
        require(name) {
            if (name === "@shared/app-config/renderer") return { __esModule: true, default: {
                getConfig: (key) => config[key],
                setConfig(patch) { writes.push(patch); Object.assign(config, patch); },
            } };
            if (name === "@/common/constant") return { shortCutKeys: keys, shortCutKeysCommands: Object.fromEntries(keys.map((key) => [key, key])) };
            if (name === "hotkeys-js") return { __esModule: true, default: hotkeys };
            if (name === "@shared/message-bus/renderer/main") return { __esModule: true, default: { sendCommand: (key) => commands.push(key) } };
            throw new Error(`Unexpected dependency ${name}`);
        },
    });
    return { shortcuts: exports.default, config, writes, bindings, commands, keys };
}

test("restoring eight shortcuts does not rewrite settings or duplicate bindings", () => {
    const { shortcuts, writes, bindings, commands, keys } = fixture();
    shortcuts.setup();
    shortcuts.setup();
    assert.equal(writes.length, 0);
    assert.equal(bindings.size, 8);
    for (const callback of bindings.keys()) callback({ preventDefault() {} });
    assert.deepEqual(commands, keys);
});

test("replacing and clearing shortcuts each persist once and remove the actual binding", () => {
    const { shortcuts, config, writes, bindings } = fixture();
    shortcuts.setup();
    shortcuts.registerLocalShortCut("key-0", ["ctrl", "x"]);
    assert.equal(writes.length, 1);
    assert.equal(bindings.size, 8);
    assert.equal(config["shortCut.shortcuts"]["key-0"].global.join("+"), "alt+0");
    assert.ok([...bindings.values()].some(({ binding }) => binding === "ctrl+x"));
    shortcuts.unregisterLocalShortCut("key-0");
    assert.equal(writes.length, 2);
    assert.equal(bindings.size, 7);
    assert.equal(config["shortCut.shortcuts"]["key-0"].local, null);
    config["shortCut.shortcuts"]["key-1"].local = null;
    shortcuts.unregisterLocalShortCut("key-1");
    assert.equal(bindings.size, 6);
    assert.equal(writes.length, 2);
});
