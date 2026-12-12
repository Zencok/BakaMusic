/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const { performance } = require("node:perf_hooks");
const groupBy = require("../src/renderer/utils/groupBy.ts").default;

const symbolKey = Symbol("artist");
const rows = [
    { group: "constructor", id: 1 },
    { group: "__proto__", id: 2 },
    { group: "constructor", id: 3 },
    { group: "toString", id: 4 },
    { group: symbolKey, id: 5 },
    { group: 7, id: 6 },
    { group: "7", id: 7 },
    { group: undefined, id: 8 },
    { group: null, id: 9 },
];
rows.forEach(Object.freeze);
Object.freeze(rows);

const fromProperty = groupBy(rows, "group");
const fromSelector = groupBy(rows, (row) => row.group);
assert.equal(Object.getPrototypeOf(fromProperty), null);
assert.deepEqual(fromProperty, fromSelector);
assert.deepEqual(fromProperty.constructor, [rows[0], rows[2]]);
assert.deepEqual(fromProperty.__proto__, [rows[1]]);
assert.deepEqual(fromProperty.toString, [rows[3]]);
assert.deepEqual(fromProperty[symbolKey], [rows[4]]);
assert.deepEqual(fromProperty[7], [rows[5], rows[6]]);
assert.deepEqual(fromProperty.undefined, [rows[7]]);
assert.deepEqual(fromProperty.null, [rows[8]]);
assert.equal(fromProperty.constructor[0], rows[0]);
assert.equal(fromProperty.constructor[1], rows[2]);
assert.deepEqual(Reflect.ownKeys(groupBy([], "group")), []);

let selectorCalls = 0;
const singleGroup = Array.from({ length: 30_000 }, (_, id) => ({ id }));
const grouped = groupBy(singleGroup, () => {
    selectorCalls++;
    return "same-folder";
});
assert.equal(selectorCalls, singleGroup.length);
assert.equal(grouped["same-folder"].length, singleGroup.length);
assert.ok(grouped["same-folder"].every((row, index) => row === singleGroup[index]));

if (process.argv.includes("--benchmark")) {
    const legacyGroup = (items) => items.reduce((groups, item) => {
        groups.folder = groups.folder ? [...groups.folder, item] : [item];
        return groups;
    }, {});
    for (const size of [10_000, 30_000]) {
        const items = singleGroup.slice(0, size);
        const startLegacy = performance.now();
        const legacy = legacyGroup(items);
        const legacyMs = performance.now() - startLegacy;
        const startLinear = performance.now();
        const linear = groupBy(items, () => "folder");
        const linearMs = performance.now() - startLinear;
        assert.deepEqual(linear.folder, legacy.folder);
        console.log(JSON.stringify({ size, legacyMs, linearMs }));
    }
}

console.log("grouping-performance: all assertions passed");
