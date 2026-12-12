import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

function load(file, dependencies = {}, globals = {}) {
    const exports = {};
    vm.runInNewContext(ts.transpileModule(
        readFileSync(new URL(file, import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } },
    ).outputText, {
        exports,
        require: (name) => {
            assert.ok(name in dependencies, `Unexpected dependency ${name}`);
            return dependencies[name];
        },
        ...globals,
    });
    return exports;
}

const resources = load("./resource-cache.ts");

test("visited lyric content stays bounded while attached and recent scroll-back rows survive", () => {
    const cache = new resources.LyricResourceCache(8);
    const groups = Array.from({ length: 300 }, () => {
        const line = () => ({ built: false, teardownContent() {
            this.built = false;
        } });
        return { element: { parentElement: null }, mainLine: line(), bgLine: line() };
    });
    for (let index = 0; index < groups.length; index++) {
        if (index > 0) groups[index - 1].element.parentElement = null;
        groups[index].element.parentElement = {};
        groups[index].mainLine.built = groups[index].bgLine.built = true;
        cache.prune(groups, index * 500);
        assert.equal(groups[index].mainLine.built, true);
        assert.ok(groups.filter((group) => group.mainLine.built).length <= 9);
        assert.ok(groups.filter((group) => group.bgLine.built).length <= 9);
    }
    // Revisiting a recently seen row reuses content, distant rows have been released.
    assert.equal(groups[298].mainLine.built, true);
    assert.equal(groups[0].mainLine.built, false);
    cache.clear();
    groups[299].element.parentElement = null;
    groups[0].element.parentElement = {};
    groups[0].mainLine.built = true;
    cache.prune(groups, 0);
    assert.equal(groups[299].mainLine.built, false);
    assert.equal(groups[0].mainLine.built, true);
});

function wrapperFixture() {
    const slots = [];
    const pendingEffects = [];
    const players = [];
    const events = new Map();
    const frames = new Map();
    let cursor = 0;
    let props = { active: false, playing: false, lyricLines: [{ startTime: 0, endTime: 1000, words: [{ word: "test" }] }] };
    const memoSlot = (factory, deps) => {
        const index = cursor++;
        const old = slots[index];
        if (!old || deps.some((item, i) => !Object.is(item, old.deps[i]))) slots[index] = { value: factory(), deps };
        return slots[index].value;
    };
    const render = (patch = {}) => {
        props = { ...props, ...patch };
        cursor = 0;
        component(props);
        const effects = pendingEffects.splice(0);
        effects.forEach(({ index }) => slots[index]?.cleanup?.());
        effects.forEach(({ index, effect, deps }) => {
            slots[index] = { deps, cleanup: effect() };
        });
    };
    const react = {
        useMemo: memoSlot,
        useRef: (initial) => memoSlot(() => ({ current: initial }), []),
        useState(initial) {
            const value = memoSlot(() => ({ current: typeof initial === "function" ? initial() : initial }), []);
            return [value.current, (next) => {
                value.current = next; render();
            }];
        },
        useEffect(effect, deps) {
            const index = cursor++;
            if (!slots[index] || deps.some((item, i) => !Object.is(item, slots[index].deps[i]))) pendingEffects.push({ index, effect, deps });
        },
    };
    const stage = { appendChild: (element) => element };
    class Player extends EventTarget {
        constructor() {
            super();
            this.currentLyricGroups = [];
            this.options = {};
            this.resizeObserver = { disconnect: () => {
                this.disconnected = true;
            } };
            players.push(this);
        }
        getElement() {
            return {};
        }
        setLyricLines(lines, time) {
            this.lines = lines; this.time = time; this.loads = (this.loads ?? 0) + 1;
        }
        setCurrentTime(time, seek = false) {
            this.time = time; this.seek = seek;
        }
        update() {
            this.updates = (this.updates ?? 0) + 1;
        }
        pause() {
            this.playing = false;
        }
        resume() {
            this.playing = true;
        }
        dispose() {
            this.disposed = true;
        }
    }
    for (const key of ["AlignAnchor", "AlignPosition", "CenterInterludeDots", "EnableBlur", "EnableScale", "EnableSpring", "HidePassedLines", "WordFadeWidth", "InactiveBrightness", "MaskObsceneWords"]) {
        Player.prototype[`set${key}`] = function(value) {
            this.options[key] = value;
        };
    }
    const document = {
        visibilityState: "visible",
        addEventListener: (name, callback) => events.set(name, callback),
        removeEventListener: (name) => events.delete(name),
    };
    const component = load("./index.tsx", {
        "./index.scss": {},
        react,
        "react/jsx-runtime": { jsx: (_, props) => {
            if (props.ref) props.ref.current = stage;
        }, jsxs: () => null },
        "@amll-core/lyric-player/dom/index": { DomLyricPlayer: Player },
        "@amll-core/lyric-player/index": { MaskObsceneWordsMode: { Disabled: 0 } },
        "./animation-state": load("./animation-state.ts"),
        "./line-play-state": load("./line-play-state.ts"),
        "./resource-cache": resources,
        "./animation-budget": { observeLyricAnimationBudget: () => () => null },
    }, {
        document, EventTarget,
        performance: { now: () => 100 },
        requestAnimationFrame: (callback) => {
            const id = frames.size + 1; frames.set(id, callback); return id;
        },
        cancelAnimationFrame: (id) => frames.delete(id),
    }).default;
    render();
    return {
        render, players, frames, events,
        frame(timestamp) {
            const [id, callback] = frames.entries().next().value;
            frames.delete(id);
            callback(timestamp);
        },
        visible(value) {
            document.visibilityState = value ? "visible" : "hidden"; events.get("visibilitychange")();
        },
        unmount() {
            slots.forEach((slot) => slot.cleanup?.());
        },
    };
}

test("hidden wrappers release players and restore identical lyrics, options and paused position", () => {
    const fixture = wrapperFixture();
    assert.equal(fixture.players.length, 0);
    fixture.render({ active: true, currentTimeMs: 800, alignPosition: 0.3, enableBlur: false });
    const first = fixture.players[0];
    assert.equal(first.loads, 1);
    fixture.render({ active: false });
    assert.equal(first.disposed, true);
    assert.equal(first.disconnected, true);
    fixture.render({ active: true });
    const second = fixture.players[1];
    assert.equal(second.loads, 1);
    assert.equal(second.time, 800);
    assert.equal(second.options.AlignPosition, 0.3);
    assert.equal(second.options.EnableBlur, false);
    assert.ok(second.updates >= 8);
    assert.equal(fixture.frames.size, 0);
    fixture.visible(false);
    assert.equal(second.disposed, true);
    fixture.render({ currentTimeMs: 920, alignPosition: 0.6 });
    assert.equal(fixture.players.length, 2);
    fixture.visible(true);
    const third = fixture.players[2];
    assert.equal(third.time, 920);
    assert.equal(third.options.AlignPosition, 0.6);
    fixture.render({ playing: true });
    assert.equal(fixture.frames.size, 1);
    fixture.visible(false);
    assert.equal(third.disposed, true);
    assert.equal(fixture.frames.size, 0);
    fixture.visible(true);
    assert.equal(fixture.players.at(-1).playing, true);
    fixture.unmount();
    assert.ok(fixture.players.every((player) => player.disposed && player.disconnected));
    assert.equal(fixture.frames.size, 0);
});

test("high-refresh wrapper frames retain the absolute lyric clock while bounding DOM updates", () => {
    const fixture = wrapperFixture();
    fixture.render({ active: true, playing: true, currentTimeMs: 1000 });
    const player = fixture.players[0];
    const initialUpdates = player.updates ?? 0;
    for (let frame = 0; frame <= 144; frame++) fixture.frame(100 + frame * 1000 / 144);
    assert.equal(player.updates - initialUpdates, 61);
    assert.equal(player.time, 2000);
    fixture.render({ currentTimeMs: 25_000 });
    assert.equal(player.time, 25_000);
    fixture.render({ playing: false });
    assert.equal(fixture.frames.size, 0);
    fixture.unmount();
});

test("bidirectional seeks and speed changes preserve clock anchors and click callbacks", () => {
    const fixture = wrapperFixture();
    const clicks = [];
    const line = { startTime: 100, endTime: 3000, isBG: true, isDuet: true, words: [{ word: "duet" }] };
    fixture.render({ active: true, playing: true, currentTimeMs: 2000, lyricLines: [line], onLineClick: (...args) => clicks.push(args) });
    const player = fixture.players[0];
    assert.equal(player.lines[0], line);
    fixture.render({ currentTimeMs: 25_000 });
    assert.equal(player.seek, true);
    fixture.render({ currentTimeMs: 1000 });
    assert.equal(player.seek, true);
    fixture.render({ speed: 2 });
    fixture.frame(600);
    assert.equal(player.time, 2000);
    fixture.render({ playing: false });
    assert.equal(player.time, 1000);
    fixture.render({ currentTimeMs: 1500 });
    assert.equal(player.time, 1500);
    assert.equal(fixture.frames.size, 0);
    const event = Object.assign(new Event("line-click"), { lineIndex: 0, line: { getLine: () => line } });
    player.dispatchEvent(event);
    assert.equal(clicks.length, 1);
    assert.equal(clicks[0][0], line);
    assert.equal(clicks[0][1], 0);
    fixture.render({ onLineClick: () => clicks.push("latest") });
    player.dispatchEvent(event);
    assert.equal(clicks.at(-1), "latest");
    fixture.render({ active: false });
    player.dispatchEvent(event);
    assert.equal(clicks.length, 2);
    fixture.unmount();
});

test("repeated visibility and activation cycles leave no player or RAF subscriptions", () => {
    const fixture = wrapperFixture();
    fixture.render({ active: true, playing: true });
    for (let cycle = 0; cycle < 20; cycle++) {
        fixture.visible(false);
        assert.equal(fixture.frames.size, 0);
        assert.ok(fixture.players.every((player) => player.disposed && player.disconnected));
        fixture.visible(true);
        assert.equal(fixture.players.filter((player) => !player.disposed).length, 1);
        assert.equal(fixture.frames.size, 1);
        fixture.render({ active: false });
        assert.equal(fixture.frames.size, 0);
        fixture.render({ active: true });
        assert.equal(fixture.frames.size, 1);
    }
    fixture.unmount();
    assert.equal(fixture.frames.size, 0);
    assert.equal(fixture.events.size, 0);
    assert.ok(fixture.players.every((player) => player.disposed && player.disconnected));
});
