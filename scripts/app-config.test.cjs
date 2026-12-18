/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const {
    createChangedConfigPatch,
    createResetConfigUpdate,
    normalizeUiFontSize,
} = require("../src/shared/app-config/config-utils");

// 对象值可能被调用方原地修改后传回（引用相同但内容已变），
// 引用相等不能作为"未变化"的证明，必须保留在补丁中。
const sharedValue = { enabled: true };
assert.deepEqual(createChangedConfigPatch(
    { alpha: 1, beta: sharedValue },
    { alpha: 1, beta: sharedValue },
), { beta: sharedValue });
assert.deepEqual(createChangedConfigPatch(
    { alpha: 1, beta: sharedValue },
    { alpha: 2, beta: sharedValue },
), { alpha: 2, beta: sharedValue });
assert.deepEqual(createChangedConfigPatch(
    { alpha: 1, beta: sharedValue },
    { alpha: 1, gamma: null },
), { gamma: null });

assert.deepEqual(createResetConfigUpdate(
    { alpha: 1, secret: "stored" },
    { alpha: 2 },
), {
    config: { alpha: 2 },
    patch: { alpha: 2, secret: null },
});

for (const size of [12, 13, 14, 15, 16]) {
    assert.equal(normalizeUiFontSize(size), size);
}
for (const value of [undefined, null, "14", 11, 16.5, 17, Infinity, NaN]) {
    assert.equal(normalizeUiFontSize(value), 13);
}
assert.equal(createResetConfigUpdate(
    { "normal.uiFontSize": 16 },
    { "normal.uiFontSize": 13 },
).patch["normal.uiFontSize"], 13);

console.log("app-config: all assertions passed");
