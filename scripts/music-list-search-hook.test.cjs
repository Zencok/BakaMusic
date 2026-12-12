/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const ts = require("typescript");
const searchMatcher = require("../src/common/search-matcher.ts");

// This harness controls deferred values explicitly. It tests the hook's data
// dependencies and results, not React's scheduling or render lifecycle.
function createHarness() {
    let caseSensitive = false;
    let deferredQuery = "";
    let memoIndex = 0;
    const memos = [];
    const react = {
        useDeferredValue: () => deferredQuery,
        useMemo: (factory, dependencies) => {
            const index = memoIndex++;
            const previous = memos[index];
            if (previous && dependencies.length === previous.dependencies.length
                && dependencies.every((value, offset) => Object.is(value, previous.dependencies[offset]))) {
                return previous.value;
            }
            const value = factory();
            memos[index] = { value, dependencies: [...dependencies] };
            return value;
        },
    };
    const filename = path.join(__dirname, "../src/hooks/useMusicListSearch.ts");
    const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2021 },
        fileName: filename,
    }).outputText;
    const exports = {};
    vm.runInNewContext(compiled, {
        exports,
        require: (specifier) => {
            if (specifier === "react") return react;
            if (specifier === "@/common/search-matcher") return searchMatcher;
            if (specifier === "./useAppConfig") {
                return { __esModule: true, default: (key) => {
                    assert.equal(key, "playMusic.caseSensitiveInSearch");
                    return caseSensitive;
                } };
            }
            throw new Error(`Unexpected hook dependency: ${specifier}`);
        },
    }, { filename });
    return {
        render: (items, query, includeLocalPath = false) => {
            memoIndex = 0;
            return exports.default(items, query, includeLocalPath);
        },
        settle: (query) => {
            deferredQuery = query;
        },
        setCaseSensitive: (value) => {
            caseSensitive = value;
        },
    };
}

const alpha = { id: "a", platform: "local", title: "Alpha", artist: "First", $$localPath: "C:/special-folder/alpha.flac" };
const beta = { id: "b", platform: "local", title: "Beta", artist: "Second", $$localPath: "C:/other/beta.flac" };
const items = [alpha, beta];
const harness = createHarness();

let result = harness.render(items, "");
assert.equal(result.filterMusicList, null);
assert.equal(result.isPending, false);

// The urgent query changes first; results keep using the controlled old value.
result = harness.render(items, "alpha");
assert.equal(result.filterMusicList, null);
assert.equal(result.isPending, true);
harness.settle("alpha");
result = harness.render(items, "alpha");
assert.deepEqual(result.filterMusicList, [alpha]);
assert.equal(result.isPending, false);
const alphaResults = result.filterMusicList;
assert.equal(harness.render(items, "alpha").filterMusicList, alphaResults);

result = harness.render(items, "beta");
assert.equal(result.filterMusicList, alphaResults);
assert.equal(result.isPending, true);

// Replacing a list during pending work must filter the new list with the old query.
const replacementAlpha = { ...alpha, id: "replacement" };
const replacementItems = [replacementAlpha, beta];
result = harness.render(replacementItems, "beta");
assert.deepEqual(result.filterMusicList, [replacementAlpha]);
assert.equal(result.isPending, true);
harness.settle("beta");
result = harness.render(replacementItems, "beta");
assert.deepEqual(result.filterMusicList, [beta]);
assert.equal(result.isPending, false);

// Configuration changes invalidate results even when list and query are unchanged.
harness.setCaseSensitive(true);
result = harness.render(replacementItems, "beta");
assert.deepEqual(result.filterMusicList, []);
harness.setCaseSensitive(false);
assert.deepEqual(harness.render(replacementItems, "beta").filterMusicList, [beta]);

harness.settle("special-folder");
assert.deepEqual(harness.render(items, "special-folder").filterMusicList, []);
assert.deepEqual(harness.render(items, "special-folder", true).filterMusicList, [alpha]);
assert.deepEqual(harness.render(items, "special-folder", false).filterMusicList, []);

// Same-identity metadata replacement must use the replacement object's fields.
harness.settle("alpha");
const renamedAlpha = { ...alpha, title: "Gamma" };
result = harness.render([renamedAlpha, beta], "alpha");
assert.deepEqual(result.filterMusicList, []);
harness.settle("gamma");
assert.deepEqual(harness.render([renamedAlpha, beta], "gamma").filterMusicList, [renamedAlpha]);

// A clear remains pending until its deferred value settles, then exposes all rows.
result = harness.render(items, "");
assert.equal(result.isPending, true);
harness.settle("");
result = harness.render(items, "");
assert.equal(result.filterMusicList, null);
assert.equal(result.isPending, false);
harness.settle("   ");
result = harness.render(items, "   ");
assert.equal(result.filterMusicList, null);
assert.equal(result.isPending, false);

console.log("music-list-search-hook: controlled hook dependency assertions passed");
