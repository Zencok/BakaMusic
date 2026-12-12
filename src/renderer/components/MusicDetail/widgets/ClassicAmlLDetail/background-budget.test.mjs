import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const exports = {};
vm.runInNewContext(ts.transpileModule(
    readFileSync(new URL("./background-budget.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
).outputText, { exports });

test("blurred background pixel work remains bounded across DPI, fullscreen and resize", () => {
    for (const [width, height, ratio] of [[1029, 642, 2], [3840, 2160, 2], [2560, 1600, 1.5], [240, 160, 1], [1080, 1920, 3], [1202, 802, 1.25]]) {
        const scale = exports.backgroundRenderScale(width, height, ratio);
        assert.ok(Math.ceil(width * ratio * scale) <= 480);
        assert.ok(Math.ceil(height * ratio * scale) <= 480);
        assert.ok(scale > 0 && scale <= 1);
    }
    assert.equal(exports.backgroundRenderScale(240, 160, 1), 1);
    assert.equal(exports.BACKGROUND_FPS, 30);
});
