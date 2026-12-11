import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

test("progress updates avoid resending unchanged system media metadata", () => {
    const calls = [];
    let now = 10_000;
    const window = { addEventListener() {} };
    const exports = {};
    vm.runInNewContext(ts.transpileModule(
        readFileSync(new URL("./install.ts", import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS } },
    ).outputText, {
        exports,
        window,
        Date: { now: () => now },
        require(name) {
            if (name === "@/host-api") return { hostApi: {
                smtcUpdate(payload) { calls.push(payload); return Promise.resolve(); },
            } };
            if (name === "@tauri-apps/api/event") return { emit: async () => {} };
            if (name === "@/common/constant") return {
                PlayerState: { Playing: 1, Paused: 2, None: 0 },
            };
            return { default: {} };
        },
    });
    // Install without native startup effects, then exercise the native update path.
    exports.installTauriBridge("main");
    window.__TAURI_INTERNALS__ = {};
    const sync = window["@shared/message-bus/main"].syncAppState;
    sync({ musicItem: { id: "one", platform: "example", duration: 120 }, playerState: 1 });
    for (let i = 0; i < 100; i++) {
        now += 250;
        sync({ progress: i / 4, duration: 120 });
    }
    assert.ok(calls.filter((payload) => "progress" in payload).length > 5);
    assert.equal(calls.filter((payload) => "duration" in payload).length, 1);
    sync({ duration: 121 });
    assert.equal(calls.at(-1).duration, 121);
    sync({ musicItem: { id: "two", platform: "example", duration: 121 } });
    assert.equal(calls.at(-1).duration, 121);
    sync({ musicItem: { id: "unknown", platform: "example" } });
    assert.equal(calls.at(-1).duration, undefined);
    sync({ duration: 180 });
    assert.equal(calls.at(-1).duration, 180);
    const count = calls.length;
    sync({ duration: 180 });
    assert.equal(calls.length, count);
});
