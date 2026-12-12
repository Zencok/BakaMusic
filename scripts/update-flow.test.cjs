/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const {
    shouldShowAvailableUpdate,
} = require("../src/renderer/utils/update-version");
const {
    renderUpdateChangelog,
} = require("../src/renderer/utils/update-changelog");
assert.equal(shouldShowAvailableUpdate("1.2.3", null, false), true);
assert.equal(shouldShowAvailableUpdate("1.2.3", "1.2.3", false), false);
assert.equal(shouldShowAvailableUpdate("1.2.3", "1.3.0", false), false);
assert.equal(shouldShowAvailableUpdate("1.3.0", "1.2.3", false), true);
assert.equal(shouldShowAvailableUpdate("1.2.3", "1.2.3", true), true);

const safeChangelog = renderUpdateChangelog([
    "## Changes",
    "- Fixed <script>alert(1)</script>",
    "[Release](https://example.com/\" onmouseover=\"alert(1))",
    "[Blocked](javascript:alert(1))",
]);
assert.match(safeChangelog, /<strong>Changes<\/strong>/);
assert.match(safeChangelog, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
assert.doesNotMatch(safeChangelog, /href="javascript:/);
assert.doesNotMatch(safeChangelog, /href="[^"]*" onmouseover=/);

console.log("update-flow: all assertions passed");
