import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

// Exercise snapshot identity and subscription lifecycle without a browser renderer.
function hookHarness() {
    const slots = [];
    let cursor = 0;
    let body;
    let value;
    let renders = 0;
    const render = () => {
        cursor = 0; renders++; value = body(); return value;
    };
    const memoSlot = (factory, deps) => {
        const index = cursor++;
        const old = slots[index];
        if (!old || deps.some((dep, i) => !Object.is(dep, old.deps[i]))) {
            slots[index] = { value: factory(), deps };
        }
        return slots[index].value;
    };
    return {
        react: {
            useMemo: memoSlot,
            useCallback: (callback, deps) => memoSlot(() => callback, deps),
            useRef: (initial) => memoSlot(() => ({ current: initial }), []),
            useSyncExternalStore(subscribe, snapshot) {
                const index = cursor++;
                const slot = slots[index] ??= {};
                slot.snapshot = snapshot;
                slot.value = snapshot();
                if (slot.subscribe !== subscribe) {
                    slot.cleanup?.();
                    slot.subscribe = subscribe;
                    slot.cleanup = subscribe(() => {
                        if (!Object.is(slot.value, slot.snapshot())) render();
                    });
                }
                return slot.value;
            },
        },
        mount(callback) {
            body = callback; return render();
        },
        render,
        value: () => value,
        renders: () => renders,
        unmount: () => slots.forEach((slot) => slot.cleanup?.()),
    };
}

function load(path, dependencies, globals = {}) {
    const exports = {};
    vm.runInNewContext(ts.transpileModule(
        readFileSync(new URL(path, import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS } },
    ).outputText, {
        exports,
        require(name) {
            assert.ok(name in dependencies, `Unexpected dependency: ${name}`);
            return dependencies[name];
        },
        ...globals,
    });
    return exports;
}

test("hidden and offstage progress consumers unsubscribe, restore current time, and clean up", () => {
    const harness = hookHarness();
    const events = new Set();
    const document = {
        visibilityState: "visible",
        addEventListener: (_, callback) => events.add(callback),
        removeEventListener: (_, callback) => events.delete(callback),
    };
    const visible = load("../../../hooks/useDocumentVisible.ts", { react: harness.react }, { document });
    const Store = load("../../../common/store.ts", { react: harness.react }).default;
    const progressStore = new Store({ currentTime: 0, duration: 120 });
    const hooks = load("./hooks.ts", {
        react: harness.react,
        "@/hooks/useDocumentVisible": visible,
        "@renderer/core/track-player/store": { __esModule: true, default: new Proxy({ progressStore }, { get: (stores, key) => stores[key] ?? new Store(null) }) },
    });
    let active = true;
    harness.mount(() => {
        const progress = hooks.useProgressWhenActive(active);
        hooks.useProgressWhenActive(active);
        return progress;
    });
    assert.equal(events.size, 1);
    assert.equal(progressStore.subscribers.size, 2);
    for (let i = 1; i <= 300; i++) progressStore.setValue({ currentTime: i / 5, duration: 120 });
    assert.equal(harness.renders(), 301);
    document.visibilityState = "hidden";
    events.forEach((callback) => callback());
    const hiddenRenders = harness.renders();
    assert.equal(progressStore.subscribers.size, 0);
    for (let i = 301; i <= 600; i++) progressStore.setValue({ currentTime: i / 5, duration: 120 });
    assert.equal(harness.renders(), hiddenRenders);
    assert.equal(harness.value().currentTime, 60);
    document.visibilityState = "visible";
    events.forEach((callback) => callback());
    assert.equal(harness.value().currentTime, 120);
    active = false;
    harness.render();
    assert.equal(progressStore.subscribers.size, 0);
    progressStore.setValue({ currentTime: 10, duration: 120 });
    active = true;
    harness.render();
    assert.equal(harness.value().currentTime, 10);
    harness.unmount();
    assert.equal(progressStore.subscribers.size, 0);
    assert.equal(events.size, 0);
});

test("listening seconds preserve ranking identity and avoid repeated sorting/filter input changes", () => {
    const harness = hookHarness();
    const Store = load("../../../common/store.ts", { react: harness.react }).default;
    const model = load("../listening-statistics/model.ts", {
        "@/common/media-util": { getMediaPrimaryKey: (item) => `${item.platform}:${item.id}` },
    });
    let recentBuilds = 0;
    let rankingBuilds = 0;
    const statistics = load("../listening-statistics/index.ts", {
        react: harness.react,
        "@/common/store": { __esModule: true, default: Store },
        "@/renderer/utils/user-perference": {},
        "./database": {},
        "./model": {
            ...model,
            getRecentListeningEntries: (state) => {
                recentBuilds++; return model.getRecentListeningEntries(state);
            },
            getMostPlayedEntries: (state) => {
                rankingBuilds++; return model.getMostPlayedEntries(state);
            },
        },
    }, { setTimeout: () => 1 });
    statistics.recordPlayback({ platform: "test", id: "one", title: "One" });
    for (let i = 1; i < 2000; i++) {
        statistics.recordPlayback({ platform: "test", id: `track-${i}`, title: `Track ${i}` });
    }
    harness.mount(() => statistics.useListeningStatistics());
    const first = harness.value();
    for (let i = 0; i < 60; i++) statistics.recordListeningDuration(1);
    assert.equal(harness.value().statistics.totalListeningSeconds, 60);
    assert.equal(harness.value().recentEntries, first.recentEntries);
    assert.equal(harness.value().mostPlayedEntries, first.mostPlayedEntries);
    assert.equal(recentBuilds, 1);
    assert.equal(rankingBuilds, 1);
    statistics.recordPlayback({ platform: "test", id: "two", title: "Two" });
    assert.equal(harness.value().recentEntries[0].musicItem.id, "two");
    assert.equal(harness.value().mostPlayedEntries.length, 2000);
    assert.equal(recentBuilds, 2);
    assert.equal(rankingBuilds, 2);
    harness.unmount();
});
