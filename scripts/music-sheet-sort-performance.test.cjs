/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const { performance } = require("node:perf_hooks");
require("./register-test-aliases.cjs");
const { MusicSheetSortType, timeStampSymbol, sortIndexSymbol } = require("../src/common/constant.ts");
const { sortMusicSheetMusicList, normalizeMusicSheetSortType } = require("../src/renderer/core/music-sheet/sort.ts");
const text = (a, b) => (a ?? "").localeCompare(b ?? "", "zh-Hans-CN", { sensitivity: "base", numeric: true });
const time = (a, b) => ((a[timeStampSymbol] ?? 0) - (b[timeStampSymbol] ?? 0))
    || ((a[sortIndexSymbol] ?? 0) - (b[sortIndexSymbol] ?? 0));
function reference(items, mode) {
    const fields = {
        title: ["title", "artist", "album"],
        artist: ["artist", "title", "album"],
        album: ["album", "title", "artist"],
    }[mode];
    return [...items].sort((a, b) => {
        if (fields) {
            for (const field of fields) {
                const compared = text(a[field], b[field]);
                if (compared) return compared;
            }
            return time(a, b);
        }
        return mode === MusicSheetSortType.Newest ? time(b, a)
            : mode === MusicSheetSortType.Oldest ? time(a, b) : 0;
    });
}
const words = ["曲目 10", "曲目 2", "周杰倫", "周杰伦", "Beyoncé", "beyonce", "ＡＢＣ", "abc", "", null, undefined, "10", "2"];
const items = words.flatMap((title, index) => words.map((artist, offset) => Object.freeze({
    id: `${index}-${offset}`, platform: "fixture", title, artist,
    album: words[(index + offset) % words.length],
    [timeStampSymbol]: (index + offset) % 3,
    [sortIndexSymbol]: offset % 2,
})));
Object.freeze(items);
for (const mode of [...Object.values(MusicSheetSortType), "invalid", null, undefined]) {
    const actual = sortMusicSheetMusicList(items, mode);
    assert.deepEqual(actual, reference(items, mode), `ordering stays identical for ${mode}`);
    assert.notEqual(actual, items, "callers receive a new list");
    assert.ok(actual.every((item) => items.includes(item)), "original objects retained");
}
assert.equal(normalizeMusicSheetSortType("invalid"), MusicSheetSortType.None);
assert.deepEqual(sortMusicSheetMusicList([], MusicSheetSortType.Title), []);
const tied = [{ id: 1, title: "ABC" }, { id: 2, title: "abc" }];
assert.deepEqual(sortMusicSheetMusicList(tied, MusicSheetSortType.Title), tied, "ties retain input order");
if (process.argv.includes("--benchmark")) {
    // Shuffle deterministically so this exercises general sorting, not only runs.
    const tracks = Array.from({ length: 20_000 }, (_, id) => ({ id, title: `曲目 ${(id * 7919) % 20000}`, artist: "Artist" }));
    const startOld = performance.now();
    const old = reference(tracks, MusicSheetSortType.Title);
    const oldMs = performance.now() - startOld;
    const startNew = performance.now();
    const optimized = sortMusicSheetMusicList(tracks, MusicSheetSortType.Title);
    const newMs = performance.now() - startNew;
    assert.deepEqual(optimized, old);
    console.log(JSON.stringify({ tracks: tracks.length, oldMs, newMs }));
}
console.log("music-sheet-sort-performance: ordering assertions passed");
