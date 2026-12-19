const assert = require("node:assert/strict");
const { dailyResult, retainLeaving } = require("../src/renderer/pages/main-page/views/recommend-sheets-view/daily");
const ready = { state: "ready", sheetItem: { id: 0, title: "Daily" }, refreshAt: 200, items: [] };
assert.equal(dailyResult(ready, "qq", 100).sheet.platform, "qq");
assert.equal(dailyResult(ready, "qq", 200).state, "updating");
assert.equal(dailyResult({ ...ready, sheetItem: null }, "qq", 100).state, "error");
assert.equal(dailyResult({ state: "unconfigured" }, "kw").state, "unconfigured");
const embedded = dailyResult({ ...ready, items: [{ id: 1 }], nextCursor: null }, "wy", 100);
assert.equal(embedded.sheet.musicList[0].platform, "wy");
const a = { id: "a" }, b = { id: "b" };
assert.deepEqual(retainLeaving([a,b], [b]), [a,b]);
assert.deepEqual(retainLeaving([a,b], [b,a]), [b,a]);
assert.deepEqual(retainLeaving([a], []), [a]);
console.log("Daily picks tests passed");

const { dailySession } = require("../src/renderer/pages/main-page/views/recommend-sheets-view/daily");
async function cacheTest() {
    let calls = 0;
    const load = async () => {
        calls++;
        return { ...ready, refreshAt: Date.now() + 30000 };
    };
    const first = dailySession("qq", 1, load);
    assert.equal(dailySession("qq", 1, load), first);
    await first.pending;
    assert.equal(dailySession("qq", 1, load).result.sheet.platform, "qq");
    assert.equal(calls, 1);
    const changed = dailySession("qq", 2, load);
    assert.notEqual(changed, first);
    await changed.pending;
    changed.expires = 0;
    const fresh = dailySession("qq", 2, load);
    await fresh.pending;
    assert.equal(calls, 3);
    assert.notEqual(dailySession("qq", 2, load, true), fresh);
    console.log("Daily cache tests passed");
}
cacheTest().catch((error) => { console.error(error); process.exitCode = 1; });
