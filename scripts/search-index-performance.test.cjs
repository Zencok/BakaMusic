/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const { performance } = require("node:perf_hooks");
const { createListSearch, createSearchMatcher } = require("../src/common/search-matcher.ts");

const values = (item) => [item.title, item.artist, item.album, item.platform, item.path];
const items = [
    { title: "周杰倫", artist: "葉惠美", album: "Beyoncé", platform: "fixture" },
    { title: "Take-Me Hand", artist: "ABC", album: 42, path: "/music/album" },
    { title: "C++ Primer", artist: null },
    { title: undefined, artist: "", album: "Tiny Me" },
];
const search = createListSearch(values);
for (const caseSensitive of [false, true]) {
    for (const query of ["", "  ", "周杰伦 叶惠美", "Beyonce", "take me", "TinyMe", "C++", "C", "abc", "ABC", "42", "music/album", "no match"]) {
        const expected = items.filter((item) => createSearchMatcher(query, { caseSensitive })(values(item)));
        assert.deepEqual(search(items, query, { caseSensitive }), expected, `${query} / ${caseSensitive}`);
    }
}
assert.equal(search(items, " "), items, "empty queries reuse the input list");
assert.equal(search(items, "ABC", { caseSensitive: true })[0], items[1]);
items[1].artist = "changed artist";
assert.equal(search(items, "ABC", { caseSensitive: true }).length, 0, "in-place field edits invalidate cached values");
assert.equal(search(items, "changed artist")[0], items[1]);
items[1].path = "/replacement";
assert.equal(search(items, "music/album").length, 0);
assert.equal(search(items, "replacement")[0], items[1]);
const replacement = { ...items[1], title: "replacement title" };
assert.deepEqual(search([replacement], "replacement title"), [replacement]);
assert.deepEqual(search([], "title"), []);

// Exceed the old 100k-field cache and verify warm searches do no field normalization.
const large = Array.from({ length: 35_000 }, (_, index) => ({
    title: `Track ${index}`, artist: `Artist ${index}`, album: `Album ${index}`,
    platform: "fixture", path: `/music/folder-${index}/track.flac`,
}));
const largeSearch = createListSearch(values);
const coldStart = performance.now();
assert.equal(largeSearch(large, "absent-first").length, 0);
const coldMs = performance.now() - coldStart;
const normalize = String.prototype.normalize;
let normalizationCalls = 0;
let warmMs;
try {
    String.prototype.normalize = function (...args) {
        normalizationCalls++;
        return normalize.apply(this, args);
    };
    const start = performance.now();
    assert.equal(largeSearch(large, "absent-second").length, 0);
    warmMs = performance.now() - start;
} finally {
    String.prototype.normalize = normalize;
}
assert.equal(normalizationCalls, 2, "only the query needs NFKC/NFKD on a warm list search");
assert.equal(largeSearch(large, "Track 34999")[0], large[34999]);
if (process.argv.includes("--benchmark")) {
    console.log(JSON.stringify({ tracks: large.length, coldMs, warmMs, warmNormalizationCalls: normalizationCalls }));
}
console.log("search-index-performance: all assertions passed");
