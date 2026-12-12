import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const exports = {};
vm.runInNewContext(ts.transpileModule(
    readFileSync(new URL("./animation-state.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
).outputText, { exports });

test("DOM lyric updates stay at sixty per second on high-refresh displays", () => {
    for (const refresh of [30, 60, 120, 144, 165, 240]) {
        const sample = exports.createLyricFrameClock();
        const times = [];
        let elapsed = 0;
        for (let frame = 0; frame < refresh * 10; frame++) {
            const timestamp = 100 + frame * 1000 / refresh;
            const delta = sample(timestamp);
            if (delta !== null) {
                times.push(timestamp);
                elapsed += delta;
            }
        }
        assert.ok(Math.abs(times.length - Math.min(refresh, 60) * 10) <= 1, `${refresh}Hz emitted ${times.length} updates`);
        assert.ok(Math.abs(elapsed - (times.at(-1) - times[0])) < 0.001);
        assert.ok(times.at(-1) >= 10_000 - 1000 / Math.min(refresh, 60));
    }
});

test("a stalled frame advances by real elapsed time and never emits catch-up bursts", () => {
    const sample = exports.createLyricFrameClock();
    assert.equal(sample(100), 0);
    assert.equal(sample(105), null);
    assert.equal(sample(1100), 1000);
    assert.equal(sample(1101), null);
    assert.ok(sample(1117) >= 16);
    // A recreated RAF effect starts with a fresh clock after pause/hide/seek.
    assert.equal(exports.createLyricFrameClock()(50_000), 0);
});
