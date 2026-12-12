import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

// Hold browser image loads explicitly. Counts describe live mocked images, not RSS.
function fixture() {
    const images = new Set();
    const canvases = [];
    let peakImages = 0;
    let createdImages = 0;
    let throwDraw = false;
    class Image {
        naturalWidth = 1024;
        naturalHeight = 1024;
        set src(value) {
            this.source = value;
            if (value) {
                images.add(this);
                peakImages = Math.max(peakImages, images.size);
            } else {
                images.delete(this);
            }
        }
        constructor() {
            createdImages++;
        }
    }
    const modules = new Map();
    function load(name) {
        if (name.startsWith("@/common/")) {
            name = `../../common/${name.slice("@/common/".length)}`;
        }
        if (modules.has(name)) return modules.get(name);
        const exports = {};
        modules.set(name, exports);
        const output = ts.transpileModule(readFileSync(new URL(`${name}.ts`, import.meta.url), "utf8"), {
            compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
        }).outputText;
        vm.runInNewContext(output, {
            exports, require: load, Image, Promise, AbortController,
            document: { createElement() {
                const canvas = {
                    width: 0, height: 0,
                    getContext: () => ({
                        drawImage() {
                            if (throwDraw) throw new Error("draw failed");
                        },
                        clearRect() {
                            return undefined;
                        },
                        getImageData: () => ({ data: new Uint8ClampedArray(256 * 256 * 4).fill(255) }),
                    }),
                    toDataURL: () => "data:image/webp;base64,small",
                };
                canvases.push(canvas);
                return canvas;
            } },
        });
        return exports;
    }
    return {
        load, images, canvases,
        peak: () => peakImages, created: () => createdImages,
        throwDraw: () => {
            throwDraw = true;
        },
    };
}
const tick = () => new Promise((resolve) => setImmediate(resolve));
const png = (id, length = 25000) => `data:image/png;base64,${id.toString().padStart(4, "0")}${"A".repeat(length)}${id}`;
async function drain(f) {
    for (let round = 0; round < 30; round++) {
        await tick();
        const current = [...f.images];
        if (!current.length) return;
        for (const image of current) image.onload?.();
    }
    assert.fail("Artwork queue did not drain");
}

test("mixed real helpers bound held decodes at two and waiting jobs at sixteen", async () => {
    const f = fixture();
    const normalize = f.load("./normalize-artwork-display-src").default;
    const optimize = f.load("./optimize-artwork-data-url").default;
    const requests = Array.from({ length: 48 }, (_, id) => (id % 2 ? normalize : optimize)(png(id)));
    await tick();
    assert.equal(f.images.size, 2);
    await drain(f);
    await Promise.all(requests);
    assert.equal(f.peak(), 2);
    assert.equal(f.created(), 18, "two active plus sixteen waiting; pressure requests bypass decode");
    assert.equal(f.images.size, 0);
    assert.ok(f.canvases.every((canvas) => canvas.width === 0 && canvas.height === 0));
    // A pressure fallback must not poison the successful-result LRU.
    const retry = optimize(png(46));
    await tick();
    assert.equal(f.images.size, 1);
    await drain(f);
    await retry;
});

test("queued source byte budget and cancellation free capacity immediately", async () => {
    const f = fixture();
    const process = f.load("./artwork-processing-queue").default;
    let release;
    const held = new Promise((resolve) => {
        release = resolve;
    });
    const run = () => held;
    const options = { retainedBytes: 0, fallback: () => "fallback" };
    const active = [process(run, options), process(run, options)];
    const controller = new AbortController();
    const queued = process(run, { ...options, retainedBytes: 8 * 1024 * 1024, signal: controller.signal });
    assert.equal(await process(run, { ...options, retainedBytes: 1 }), "fallback");
    controller.abort();
    assert.equal(await queued, "fallback");
    let started = false;
    const replacement = process(async () => {
        started = true; return "replacement";
    }, {
        ...options, retainedBytes: 8 * 1024 * 1024,
    });
    release("done");
    await Promise.all([...active, replacement]);
    assert.equal(started, true);
});

test("rejected active work drains queued work and already-aborted sources never decode", async () => {
    const f = fixture();
    const process = f.load("./artwork-processing-queue").default;
    let reject;
    const held = new Promise((_, fail) => {
        reject = fail;
    });
    const options = { retainedBytes: 1, fallback: () => "fallback" };
    const first = process(() => held, options);
    const second = process(() => held, options);
    const rejected = Promise.allSettled([first, second]);
    const queued = process(async () => "drained", options);
    reject(new Error("fixture failure"));
    assert.equal(await queued, "drained");
    assert.ok((await rejected).every((result) => result.status === "rejected"));
    const controller = new AbortController();
    controller.abort();
    const src = png(100);
    assert.equal(await f.load("./normalize-artwork-display-src").default(src, controller.signal), src);
    assert.equal(f.created(), 0);
});

test("active stale decode cancels, clears handlers and permits a fresh request", async () => {
    const f = fixture();
    const normalize = f.load("./normalize-artwork-display-src").default;
    const controller = new AbortController();
    const src = png(101);
    const old = normalize(src, controller.signal);
    await tick();
    const staleImage = [...f.images][0];
    controller.abort();
    assert.equal(await old, src);
    assert.equal(staleImage.source, "");
    assert.equal(staleImage.onload, null);
    assert.equal(staleImage.onerror, null);
    const fresh = normalize(src);
    await tick();
    assert.equal(f.images.size, 1);
    await drain(f);
    assert.equal(await fresh, src);
});

test("JPEG bypass requires a signature; decode and canvas failures release images and allow retries", async () => {
    const f = fixture();
    const normalize = f.load("./normalize-artwork-display-src").default;
    const jpeg = "data:image/jpeg;base64,/9j/opaque";
    assert.equal(await normalize(jpeg), jpeg);
    assert.equal(f.created(), 0);
    const fake = "data:image/jpeg;base64,not-jpeg";
    const failed = normalize(fake);
    await tick();
    const image = [...f.images][0];
    image.onerror();
    assert.equal(await failed, fake);
    assert.equal(image.onload, null);
    assert.equal(image.onerror, null);
    assert.equal(image.source, "");
    const retry = normalize(fake);
    await tick();
    assert.equal(f.images.size, 1);
    await drain(f);
    await retry;
    f.throwDraw();
    const optimize = f.load("./optimize-artwork-data-url").default;
    const throwing = optimize(png(202));
    await drain(f);
    await throwing;
    assert.equal(f.images.size, 0);
    assert.ok(f.canvases.every((canvas) => canvas.width === 0 && canvas.height === 0));
});

test("MusicBar cancels a retired palette decode and only publishes the fresh source", async () => {
    const f = fixture();
    const file = readFileSync(new URL("../components/MusicBar/index.tsx", import.meta.url), "utf8");
    const source = ts.createSourceFile("index.tsx", file, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const functions = source.statements.filter((node) => ts.isFunctionDeclaration(node)
        && ["getCachedMusicBarPalette", "setCachedMusicBarPalette", "extractMusicBarStyle"].includes(node.name?.text));
    let effect;
    function visit(node) {
        if (ts.isCallExpression(node) && node.expression.getText(source) === "useEffect"
            && node.arguments[0]?.getText(source).includes("syncMusicBarArtwork")) {
            effect = node.arguments[0].getText(source);
        }
        ts.forEachChild(node, visit);
    }
    visit(source);
    assert.ok(effect);
    const published = [];
    let builds = 0;
    const output = ts.transpileModule(`
        const musicBarPaletteCache = new Map();
        const MAX_MUSIC_BAR_PALETTE_CACHE_SIZE = 40;
        const DEFAULT_MUSIC_BAR_STYLES = { light: {}, dark: {} };
        ${functions.map((node) => node.getText(source)).join("\n")}
        exports.run = (artwork) => (${effect})();
    `, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
    const exports = {};
    const queue = f.load("./artwork-processing-queue");
    vm.runInNewContext(output, {
        exports, AbortController, Map,
        processArtwork: queue.default,
        loadArtworkImage: queue.loadArtworkImage,
        releaseArtworkImage: queue.releaseArtworkImage,
        estimateStringBytes: (value) => value.length * 2,
        normalizeArtworkDisplaySrc: f.load("./normalize-artwork-display-src").default,
        getArtworkCacheKey: f.load("./normalize-artwork-display-src").getArtworkCacheKey,
        buildMusicBarPalette: () => {
            builds++; return { light: { id: builds }, dark: {} };
        },
        // Palette canvases use the same fixture as the real helper canvas path.
        document: { createElement: () => ({
            width: 0, height: 0,
            getContext: () => ({ drawImage() {
                return undefined;
            }, getImageData: () => ({ data: new Uint8ClampedArray(32 * 32 * 4) }) }),
        }) },
        isFlatUiStyleActive: () => false,
        musicDetailShown: false,
        getActiveThemeScheme: () => "light",
        setMusicBarStyle: (style) => published.push(style),
    });
    // Network artwork bypasses normalization and enters the actual palette decode.
    const retire = exports.run("https://example.test/old.png");
    await tick();
    const stale = [...f.images][0];
    retire();
    const cleanup = exports.run("https://example.test/fresh.png");
    await tick();
    assert.equal(stale.source, "");
    assert.equal(stale.onload, null);
    assert.equal(stale.onerror, null);
    assert.equal(f.images.size, 1);
    assert.equal([...f.images][0].source, "https://example.test/fresh.png");
    await drain(f);
    assert.equal(builds, 1);
    assert.equal(published.length, 1);
    assert.equal(published[0].id, 1);
    assert.equal(f.images.size, 0);
    cleanup();
});
