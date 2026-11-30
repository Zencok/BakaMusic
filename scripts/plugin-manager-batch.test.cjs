const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const ts = require("typescript");
const base = path.resolve(__dirname, "../src/renderer/pages/main-page/views/plugin-manager-view");
function load(name) {
    const filename = path.join(base, `${name}.ts`);
    const output = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const module = { exports: {} };
    vm.runInNewContext(output, { exports: module.exports, module, require: (specifier) => load(specifier), Error, Set });
    return module.exports;
}
async function main() {
    const { updateSelectedPlugins, uninstallSelectedPlugins } = load("batch-update");
    const plugins = [
        { id: "native", name: "Native", srcUrl: " https://example.test/shared " },
        { id: "local", name: "Local" },
        { id: "lx", name: "LX", srcUrl: "https://example.test/shared", conversion: { format: "lx-to-v2" } },
        { id: "failed", name: "Failed", srcUrl: "https://example.test/failed" },
        { id: "after", name: "After", srcUrl: "https://example.test/after" },
    ];
    let active = 0;
    let maximum = 0;
    const calls = [];
    const result = await updateSelectedPlugins([...plugins, plugins[0]], async (url, options) => {
        active += 1;
        maximum = Math.max(maximum, active);
        calls.push([url, options.kind, options.expectedId]);
        await new Promise((resolve) => setImmediate(resolve));
        active -= 1;
        if (url.endsWith("failed")) throw new Error("fixture failure");
    });
    assert.equal(maximum, 1, "registry mutations run sequentially");
    assert.deepEqual(calls, [
        ["https://example.test/shared", "auto", "native"],
        ["https://example.test/shared", "lx", "lx"],
        ["https://example.test/failed", "auto", "failed"],
        ["https://example.test/after", "auto", "after"],
    ], "each identity retains its own import kind even when update URLs match");
    assert.equal(result.succeeded, 3);
    assert.equal(result.skipped, 1);
    assert.equal(result.failures.length, 1);
    assert.equal(result.failures[0].plugin, "Failed");
    assert.equal(result.failures[0].error, "fixture failure");
    const catalog = new Map([["native", 1], ["lx", 1]]);
    await updateSelectedPlugins([plugins[0]], async (_url, { expectedId }) => {
        assert.equal(expectedId, "native", "selected catalog update is pinned to a package identity");
        catalog.set(expectedId, catalog.get(expectedId) + 1);
    });
    assert.equal(catalog.get("native"), 2);
    assert.equal(catalog.get("lx"), 1, "unselected catalog package stays untouched");
    const empty = await updateSelectedPlugins([], () => { throw new Error("must not run"); });
    assert.equal(empty.succeeded, 0);
    assert.equal(empty.failures.length, 0);
    const removals = [];
    active = 0;
    maximum = 0;
    const selected = [plugins[0], plugins[3], plugins[4]].map((plugin) => ({ ...plugin, hash: plugin.id }));
    const removed = await uninstallSelectedPlugins([...selected, selected[0]], async (hash) => {
        active += 1;
        maximum = Math.max(maximum, active);
        removals.push(hash);
        await new Promise((resolve) => setImmediate(resolve));
        active -= 1;
        if (hash === "failed") throw new Error("remove failure");
    });
    assert.equal(maximum, 1, "uninstall registry writes run sequentially");
    assert.deepEqual(removals, ["native", "failed", "after"], "only selected packages are removed once, including after a failure");
    assert.equal(removed.succeeded, 2);
    assert.equal(removed.failures.length, 1);
    assert.equal(removed.failures[0].error, "remove failure");
    const emptyRemoval = await uninstallSelectedPlugins([], () => { throw new Error("must not call any uninstall API"); });
    assert.equal(emptyRemoval.succeeded, 0);
    console.log("Plugin manager batch passed: sequential updates, per-plugin format, local skip, identity deduplication, failure isolation and empty selection.");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
