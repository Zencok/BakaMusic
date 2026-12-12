import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const exports = {};
vm.runInNewContext(ts.transpileModule(
    readFileSync(new URL("./abortable-artwork.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
).outputText, { exports, DOMException });

test("retiring a hung cover IPC releases its wait and tolerates late rejection", async () => {
    let rejectWork;
    const work = new Promise((_, reject) => {
        rejectWork = reject;
    });
    const controller = new AbortController();
    const result = exports.default(work, controller.signal);
    controller.abort();
    await assert.rejects(result, { name: "AbortError" });
    rejectWork(new Error("late IPC failure"));
    await new Promise(resolve => setImmediate(resolve));
});

test("successful artwork and already retired sessions settle correctly", async () => {
    const controller = new AbortController();
    assert.equal(await exports.default(Promise.resolve("cover"), controller.signal), "cover");
    controller.abort();
    await assert.rejects(exports.default(Promise.resolve("late"), controller.signal), { name: "AbortError" });
});
