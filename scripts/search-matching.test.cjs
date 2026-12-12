/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const {
    createSearchMatcher,
    matchesSearchValues,
    normalizeSearchValue,
} = require("../src/common/search-matcher.ts");

assert.equal(normalizeSearchValue("ＡＢＣ 音樂"), "abc 音乐");
assert.equal(matchesSearchValues(["周杰倫", "葉惠美"], "周杰伦 叶惠美"), true);
assert.equal(matchesSearchValues(["周杰伦", "叶惠美"], "周杰倫 葉惠美"), true);
assert.equal(matchesSearchValues(["Take-Me Hand"], "take me"), true);
assert.equal(matchesSearchValues(["Tiny Me"], "tinyme"), true);
assert.equal(matchesSearchValues(["Beyoncé"], "beyonce"), true);
assert.equal(matchesSearchValues(["C language"], "C++"), false);
assert.equal(matchesSearchValues(["C++ Primer"], "C++"), true);
assert.equal(matchesSearchValues(["ABC"], "abc", { caseSensitive: true }), false);
assert.equal(createSearchMatcher("")([]), true);

assert.equal(matchesSearchValues(["ABC"], "abc"), true);
assert.equal(matchesSearchValues(["ABC"], "abc", { caseSensitive: true }), false);
assert.equal(matchesSearchValues(["ABC"], "ABC", { caseSensitive: true }), true);
assert.equal(matchesSearchValues(["周杰倫"], "周杰伦"), true);
assert.equal(matchesSearchValues(["周杰倫"], "周杰伦", { caseSensitive: true }), true);

console.log("search-matching: all assertions passed");
