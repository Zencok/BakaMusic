import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

function fixture() {
    const exports = {};
    let receiveSnapshot;
    const nativePlayback = {
        onSnapshot(callback) { receiveSnapshot = callback; return () => {}; },
        command: async () => {},
    };
    vm.runInNewContext(ts.transpileModule(
        readFileSync(new URL("./libmpv-audio-controller.ts", import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS } },
    ).outputText, {
        exports,
        navigator: { mediaSession: {} },
        MediaMetadata: class {},
        require(name) {
            if (name.endsWith("/native-playback/renderer")) return { __esModule: true, default: nativePlayback };
            if (name.endsWith("/constant")) return { PlayerState: { None: 0, Playing: 1, Paused: 2, Buffering: 3 } };
            if (name === "./controller-base") return { __esModule: true, default: class {} };
            if (name.endsWith("/plugin-media")) return { normalizeNativeSourceUrl: (url) => url };
            if (name.endsWith("/default-album-cover")) return { getDefaultAlbumCover: () => "cover" };
            if (name.endsWith("/enum")) return { ErrorReason: {} };
            return { __esModule: true, default: {}, toast: {}, toError: (error) => error };
        },
    });
    const controller = new exports.default();
    controller.sourceAssigned = true;
    controller.sourceId = "track";
    const progress = [];
    controller.onProgressUpdate = (value) => progress.push(value);
    const snapshot = (values = {}) => receiveSnapshot({
        sourceId: controller.sourceId, state: "paused", currentTime: 5, duration: 120,
        ...values,
    });
    return { controller, progress, snapshot };
}

test("repeated native snapshots skip progress work without losing state or completion", () => {
    const { controller, progress, snapshot } = fixture();
    let ended = 0;
    controller.onEnded = () => ended++;
    snapshot();
    for (let i = 0; i < 10_000; i++) snapshot();
    assert.equal(progress.length, 1);
    snapshot({ state: "playing" });
    assert.equal(controller.playerState, 1);
    snapshot({ currentTime: 6 });
    snapshot({ currentTime: 6, duration: 121 });
    assert.equal(progress.length, 3);
    snapshot({ currentTime: 6, duration: 121, ended: true });
    assert.equal(ended, 1);
});

test("a new source still reports matching initial progress", () => {
    const { controller, progress, snapshot } = fixture();
    snapshot();
    controller.setTrackSource({ url: "https://example.test/audio" }, { id: "next" });
    snapshot();
    assert.equal(progress.length, 2);
});
