import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { getEventListeners } from "node:events";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const tick = () => new Promise((resolve) => setImmediate(resolve));
function deferred() {
    let resolve, reject;
    const promise = new Promise((done, fail) => {
        resolve = done; reject = fail;
    });
    return { promise, resolve, reject };
}

// Run the real component/effects with deterministic browser and renderer resources.
// Renderer calls describe lifecycle ordering; they do not measure GPU allocation.
function fixture() {
    const slots = [];
    const renderers = [];
    const images = new Set();
    const controllers = [];
    const uploads = [];
    const ipc = new Map();
    let cursor = 0;
    let visible = true;
    let playing = false;
    let props = { active: true, artwork: "data:image/png;base64,initial" };
    let pendingEffects = [];
    let liveUploads = 0;
    let peakUploads = 0;
    const host = { clientWidth: 1200, clientHeight: 800, append() {
        return undefined;
    } };
    const motionListeners = new Set();
    const motion = {
        matches: false,
        addEventListener: (_, callback) => motionListeners.add(callback),
        removeEventListener: (_, callback) => motionListeners.delete(callback),
    };
    class Controller extends AbortController {
        constructor() {
            super(); controllers.push(this);
        }
    }
    class Image {
        set src(value) {
            this.source = value;
            if (!value) {
                images.delete(this); return;
            }
            images.add(this);
            queueMicrotask(() => value.includes("bad") ? this.onerror?.() : this.onload?.());
        }
    }
    class Renderer {
        events = [];
        paused = false;
        disposed = false;
        constructor(canvas) {
            this.canvas = canvas; renderers.push(this);
        }
        setFPS(value) {
            this.fps = value;
        }
        setFlowSpeed() {
            return undefined;
        }
        setHasLyric() {
            return undefined;
        }
        setRenderScale(value) {
            this.scale = value;
        }
        setStaticMode(value) {
            this.static = value; this.events.push("static");
        }
        pause() {
            this.paused = true; this.events.push("pause");
        }
        resume() {
            this.paused = false; this.events.push("resume");
        }
        setAlbum(image) {
            this.events.push("upload");
            liveUploads++;
            peakUploads = Math.max(peakUploads, liveUploads);
            const work = deferred();
            uploads.push({ ...work, source: image.source, renderer: this });
            return work.promise.finally(() => {
                liveUploads--; this.events.push("uploaded");
            });
        }
        dispose() {
            this.disposed = true; this.events.push("dispose");
        }
    }
    const react = {
        useRef(value) {
            const index = cursor++; return slots[index] ??= { current: value };
        },
        useState(value) {
            const index = cursor++;
            const state = slots[index] ??= { value };
            return [state.value, (next) => {
                state.value = next;
            }];
        },
        useEffect(callback, deps) {
            const index = cursor++;
            const previous = slots[index];
            if (!previous || deps.some((value, offset) => !Object.is(value, previous.deps[offset]))) {
                pendingEffects.push({ index, previous, callback, deps });
            }
        },
    };
    const modules = new Map();
    function load(name) {
        if (modules.has(name)) return modules.get(name);
        const exports = {};
        modules.set(name, exports);
        const output = ts.transpileModule(readFileSync(new URL(`${name}.ts${name === "./background" ? "x" : ""}`, import.meta.url), "utf8"), {
            compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
        }).outputText;
        const defaults = (value) => ({ __esModule: true, default: value });
        vm.runInNewContext(output, {
            exports, Image, AbortController: Controller, DOMException,
            ResizeObserver: class {
                observe() {
                    return undefined;
                } disconnect() {
                    return undefined;
                }
            },
            window: { devicePixelRatio: 2, addEventListener() {
                return undefined;
            }, removeEventListener() {
                return undefined;
            }, matchMedia: () => motion },
            document: { createElement: () => ({ clientWidth: 1202, clientHeight: 802, style: {}, remove() {
                return undefined;
            }, getContext: () => ({
                getExtension: () => ({ loseContext() {
                    renderers.at(-1).events.push("loseContext");
                } }),
            }) }) },
            require(id) {
                if (id === "react") return react;
                if (id === "react/jsx-runtime") return { jsx: (_, value) => {
                    if (value.ref) value.ref.current = host;
                    return { props: value };
                } };
                if (id.includes("mesh-renderer")) return { MeshGradientRenderer: Renderer };
                if (id.includes("useDocumentVisible")) return defaults(() => visible);
                if (id.includes("track-player/hooks")) return { usePlayerState: () => playing ? "playing" : "paused" };
                if (id.includes("common/constant")) return { PlayerState: { Playing: "playing" } };
                if (id.includes("node-runtime")) return defaults({ fetchCoverImage: (url) => ipc.get(url)?.promise
                    ?? Promise.resolve({ dataBase64: url, mimeType: "image/png" }) });
                if (id.includes("bounded-lru-cache")) return {
                    ...defaults(class extends Map {
                        constructor() {
                            super();
                        }
                    }), estimateStringBytes: (value) => value.length * 2,
                };
                return load(id);
            },
        });
        return exports;
    }
    const Component = load("./background").default;
    function render(patch = {}) {
        props = { ...props, ...patch };
        cursor = 0;
        pendingEffects = [];
        const view = Component(props);
        // React cleans up changed effects before setting up their replacements.
        for (const effect of pendingEffects) effect.previous?.cleanup?.();
        for (const effect of pendingEffects) slots[effect.index] = {
            deps: effect.deps, cleanup: effect.callback(),
        };
        return view.props;
    }
    return {
        render, renderers, controllers, uploads, images, ipc,
        peakUploads: () => peakUploads,
        session: () => slots.find((slot) => slot?.current?.renderer)?.current,
        visible: (next) => {
            visible = next;
        },
        playing: (next) => {
            playing = next;
        },
        motion: (next) => {
            motion.matches = next; for (const callback of motionListeners) callback();
        },
    };
}

test("empty backgrounds stay paused until upload; playing and reduced motion resume correctly", async () => {
    const f = fixture();
    f.playing(true);
    f.render();
    const renderer = f.renderers[0];
    assert.equal(renderer.paused, true);
    assert.equal(renderer.fps, 30);
    assert.ok(renderer.scale > 0 && Math.ceil(1202 * 2 * renderer.scale) <= 480);
    await tick();
    assert.equal(renderer.paused, true, "decoding alone must not animate an empty renderer");
    f.uploads[0].resolve();
    await tick();
    assert.equal(renderer.paused, false);
    assert.equal(renderer.static, false);
    assert.equal(f.render()["data-renderer-ready"], "true");
    f.playing(false); f.render();
    assert.equal(renderer.static, true);
    f.playing(true); f.render();
    assert.equal(renderer.static, false);
    f.motion(true);
    assert.equal(renderer.static, true);
    f.motion(false);
    assert.equal(renderer.static, false);
});

test("stalled upload retains only its upload promise and canceled source waits retire", async () => {
    const f = fixture();
    f.render();
    await tick();
    const pending = f.session().pending;
    for (let index = 0; index < 64; index++) {
        f.render({ artwork: `data:image/png;base64,source-${index}` });
        await tick();
        assert.equal(f.session().pending, pending, "source waits must never append to the GPU upload chain");
    }
    assert.equal(f.uploads.length, 1);
    assert.ok(f.controllers.slice(0, -1).every((controller) => controller.signal.aborted));
    assert.ok(f.controllers.slice(0, -1).every((controller) => getEventListeners(controller.signal, "abort").length === 0));
    assert.equal(getEventListeners(f.controllers.at(-1).signal, "abort").length, 1,
        "only the current source retains an active upload wait");
    f.uploads[0].resolve();
    await tick();
    assert.equal(f.uploads.length, 2);
    assert.equal(f.uploads[1].source, "data:image/png;base64,source-63");
    assert.equal(f.peakUploads(), 1);
    f.uploads[1].resolve();
    await tick();
    assert.equal(f.images.size, 0);
    assert.equal(f.render()["data-renderer-ready"], "true");
});

test("stalled IPC retires immediately and cannot block replacement or hidden disposal", async () => {
    const f = fixture();
    const url = "https://example.test/stalled.png";
    const stalled = deferred();
    f.ipc.set(url, stalled);
    f.render({ artwork: url });
    await tick();
    assert.equal(f.uploads.length, 0);
    const renderer = f.renderers[0];
    assert.equal(renderer.paused, true);
    f.render({ artwork: "data:image/png;base64,fresh" });
    await tick();
    assert.equal(f.uploads.length, 1);
    f.uploads[0].resolve();
    await tick();
    f.render({ artwork: url });
    await tick();
    f.visible(false); f.render();
    await tick();
    assert.equal(renderer.disposed, true, "unrelated IPC must not retain GPU resources");
    stalled.reject(new Error("late IPC failure"));
    await tick();
    assert.equal(f.uploads.length, 1);
});

test("replacement readiness resets and failed artwork stays on the fallback", async () => {
    const f = fixture();
    f.render(); await tick();
    f.uploads[0].resolve(); await tick();
    assert.equal(f.render()["data-renderer-ready"], "true");
    f.render({ artwork: "data:image/png;base64,bad" });
    await tick();
    assert.equal(f.render()["data-renderer-ready"], "false");
    assert.equal(f.images.size, 0);
    const renderer = f.renderers[0];
    assert.equal(renderer.paused, true);
    const resumes = renderer.events.filter((event) => event === "resume").length;
    f.playing(true); f.render(); f.motion(true); f.motion(false);
    assert.equal(renderer.paused, true, "motion changes must not revive the hidden previous canvas");
    const stalled = deferred();
    f.ipc.set("https://example.test/replacement.png", stalled);
    f.render({ artwork: "https://example.test/replacement.png" }); await tick();
    assert.equal(f.render()["data-renderer-ready"], "false");
    assert.equal(renderer.paused, true);
    assert.equal(renderer.events.filter((event) => event === "resume").length, resumes);
    f.render({ artwork: "data:image/png;base64,recovered" });
    await tick();
    assert.equal(f.uploads.length, 2);
    f.uploads[1].resolve(); await tick();
    assert.equal(f.render()["data-renderer-ready"], "true");
});

test("hide waits for real GPU upload before disposal and show creates a fresh session", async () => {
    const f = fixture();
    f.render(); await tick();
    const renderer = f.renderers[0];
    f.visible(false); f.render(); await tick();
    assert.equal(renderer.paused, true);
    assert.equal(renderer.disposed, false);
    assert.equal(f.images.size, 1, "in-flight setAlbum still owns its decoded image");
    f.uploads[0].resolve(); await tick();
    assert.equal(renderer.disposed, true);
    assert.equal(f.images.size, 0);
    assert.ok(renderer.events.indexOf("uploaded") < renderer.events.indexOf("dispose"));
    assert.ok(renderer.events.indexOf("dispose") < renderer.events.indexOf("loseContext"));
    f.visible(true); f.render(); await tick();
    assert.equal(f.renderers.length, 2);
    assert.equal(f.renderers[1].paused, true);
    f.uploads[1].resolve(); await tick();
    assert.equal(f.renderers[1].paused, false);
    assert.equal(f.renderers[1].static, true);
    assert.equal(f.render()["data-renderer-ready"], "true");
});
