import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const exports = {};
const observers = [];
class Element {
    constructor(active) {
        this.active = active;
    }
    closest() {
        return { classList: { contains: () => this.active } };
    }
}
class KeyframeEffect {
    constructor(target) {
        this.target = target;
    }
}
class MutationObserver {
    constructor(callback) {
        this.callback = callback; observers.push(this);
    }
    observe(root, options) {
        this.root = root; this.options = options;
    }
    disconnect() {
        this.disconnected = true;
    }
}
vm.runInNewContext(ts.transpileModule(
    readFileSync(new URL("./animation-budget.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
).outputText, {
    exports, Element, KeyframeEffect, MutationObserver,
    require: () => ({ default: { lyricMainLine: "main", active: "active" } }),
});

test("idle transforms release layers while active lyrics, masks and reverse motion survive", () => {
    const animation = (id, active = false, playState = "paused") => ({
        id, playState, effect: new KeyframeEffect(new Element(active)),
        listeners: new Map(),
        addEventListener(name, handler) {
            this.listeners.set(name, handler);
        },
        removeEventListener(name) {
            this.listeners.delete(name);
        },
        cancel() {
            this.cancelled = true; this.playState = "idle";
        },
    });
    const future = animation("emphasize-word-a-0");
    const float = animation("float-word");
    const current = animation("emphasize-word-b-0", true);
    const pausedCurrent = animation("float-word", true);
    const mask = animation("fade-word-a-0");
    const reverse = animation("float-word", false, "running");
    reverse.playbackRate = -1;
    const unrelated = animation("other-animation");
    const root = { getAnimations: () => [future, float, current, pausedCurrent, mask, reverse, unrelated] };
    const stop = exports.observeLyricAnimationBudget(root);
    const observed = observers.at(-1);
    assert.equal(future.cancelled, true);
    assert.equal(float.cancelled, true);
    for (const effect of [current, pausedCurrent, mask, reverse, unrelated]) {
        assert.equal(effect.cancelled, undefined);
    }
    // The original object is retained and can be reactivated by AMLL on seek.
    future.effect.target.active = true;
    future.playState = "running";
    future.cancelled = false;
    observed.callback();
    assert.equal(future.cancelled, false);
    // Reverse motion finishes without another lyric/class mutation.
    reverse.playState = "finished";
    reverse.listeners.get("finish")();
    assert.equal(reverse.cancelled, true);
    assert.deepEqual(Array.from(observed.options.attributeFilter), ["class"]);
    stop();
    assert.equal(observed.disconnected, true);
    assert.equal(future.listeners.size, 0);
});
