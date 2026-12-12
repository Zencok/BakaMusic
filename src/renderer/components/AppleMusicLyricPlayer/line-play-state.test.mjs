import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const exports = {};
vm.runInNewContext(ts.transpileModule(
    readFileSync(new URL("./line-play-state.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
).outputText, { exports });

function line(startTime, endTime, timing = "word") {
    const element = { dataset: {} };
    let reads = 0;
    return {
        getLine: () => ({ startTime, endTime, timing }),
        getElement: () => {
            reads++; return element;
        },
        element,
        reads: () => reads,
    };
}

test("line chrome stays unchanged between boundaries and syncs at exact boundaries", () => {
    const mainLine = line(1000, 3000);
    const bgLine = line(2000, 4000, "line");
    const groups = [{ mainLine, bgLine }];
    const sync = exports.createLinePlayStateSynchronizer((item) => item.timing);
    sync(groups, 0);
    for (let time = 16; time < 1000; time += 16) sync(groups, time);
    assert.equal(mainLine.reads(), 1);
    assert.equal(mainLine.element.dataset.lyricPlayState, "future");
    sync(groups, 1000);
    assert.equal(mainLine.element.dataset.lyricPlayState, "current");
    sync(groups, 2000);
    assert.equal(bgLine.element.dataset.lyricPlayState, "current");
    assert.equal(bgLine.element.dataset.lyricTiming, "line");
    sync(groups, 3000);
    assert.equal(mainLine.element.dataset.lyricPlayState, "played");
    sync(groups, 4000);
    assert.equal(bgLine.element.dataset.lyricPlayState, "played");
    const reads = mainLine.reads();
    sync(groups, 60_000);
    assert.equal(mainLine.reads(), reads);
});

test("backward and forward seeks and replacement lyrics synchronize immediately", () => {
    const mainLine = line(1000, 2000);
    const groups = [{ mainLine }];
    const sync = exports.createLinePlayStateSynchronizer(() => "line");
    sync(groups, 1500);
    sync(groups, 500);
    assert.equal(mainLine.element.dataset.lyricPlayState, "future");
    sync(groups, 4000);
    assert.equal(mainLine.element.dataset.lyricPlayState, "played");
    const replacement = line(3000, 5000);
    sync([{ mainLine: replacement }], 4000);
    assert.equal(replacement.element.dataset.lyricPlayState, "current");
});
