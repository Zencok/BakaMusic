import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

function artworkHarness({ drawFailure = false, loadFailure = false, transparentBorder = false } = {}) {
    let active = 0;
    let peak = 0;
    let created = 0;
    const loads = [];
    const modules = new Map();
    const images = [];
    const outputs = [];
    class Image {
        naturalWidth = 4096;
        naturalHeight = 4096;
        onload = null;
        onerror = null;
        value = "";
        constructor() { images.push(this); }
        set src(value) {
            if (this.value) active--;
            this.value = value;
            if (value) {
                active++;
                created++;
                peak = Math.max(peak, active);
                loads.push(() => loadFailure ? this.onerror?.(new Error("decode failed")) : this.onload?.());
            }
        }
        get src() { return this.value; }
    }
    const document = { createElement() {
        return { width: 0, height: 0, toDataURL() {
            outputs.push({ width: this.width, height: this.height });
            return "data:image/webp;base64,thumbnail";
        }, getContext() {
            return {
                drawImage() { if (drawFailure) throw new Error("drawing failed"); },
                clearRect() {},
                getImageData(_x, _y, width, height) {
                    const data = new Uint8ClampedArray(width * height * 4).fill(255);
                    if (transparentBorder) {
                        for (let y = 0; y < height; y++) {
                            for (let x = 0; x < width; x++) {
                                if (x < width / 4 || x >= width * 3 / 4 || y < height / 4 || y >= height * 3 / 4) {
                                    data[(y * width + x) * 4 + 3] = 0;
                                }
                            }
                        }
                    }
                    return { data };
                },
            };
        } };
    } };
    function load(name) {
        const path = new URL(`${name}.ts`, import.meta.url);
        if (modules.has(path.href)) return modules.get(path.href);
        const exports = {};
        modules.set(path.href, exports);
        vm.runInNewContext(ts.transpileModule(readFileSync(path, "utf8"), {
            compilerOptions: { module: ts.ModuleKind.CommonJS },
        }).outputText, { exports, Image, document, require: load });
        return exports;
    }
    return {
        load,
        images,
        outputs,
        metrics: () => ({ active, peak, created }),
        async finish() {
            // Each completed decode can start another queued job in microtasks.
            for (let iteration = 0; iteration < 200; iteration++) {
                loads.splice(0).forEach((complete) => complete());
                await new Promise(setImmediate);
                if (!active && !loads.length) return;
                if (drawFailure && !loads.length) return;
            }
            throw new Error("artwork processing failed to settle");
        },
    };
}

test("normalization and thumbnails share a bounded full-resolution decode budget", async () => {
    const harness = artworkHarness();
    const normalize = harness.load("./normalize-artwork-display-src").default;
    const optimize = harness.load("./optimize-artwork-data-url").default;
    const tasks = [];
    for (let index = 0; index < 48; index++) {
        const source = `data:image/png;base64,${String(index).padStart(10, "0")}${"a".repeat(30_000)}`;
        tasks.push(index % 2 ? normalize(source) : optimize(source));
    }
    await harness.finish();
    const results = await Promise.all(tasks);
    console.log("48 concurrent 4096px artwork requests:", harness.metrics());
    assert.ok(harness.metrics().created <= 18, "waiting job count exceeded budget");
    assert.ok(results.every((result) => result.startsWith("data:image/")), "overloaded work lost its original artwork");
    assert.ok(harness.metrics().peak <= 2, "full-resolution decoder concurrency exceeded budget");
    assert.equal(harness.metrics().active, 0);
});

test("failed thumbnail drawing releases its decoded image and handlers", async () => {
    const harness = artworkHarness({ drawFailure: true });
    const optimize = harness.load("./optimize-artwork-data-url").default;
    const source = `data:image/png;base64,${"b".repeat(30_000)}`;
    const task = optimize(source);
    await harness.finish();
    assert.equal(await task, source);
    assert.equal(harness.metrics().active, 0);
    assert.ok(harness.images.every((image) => !image.onload && !image.onerror));
});

test("transparent artwork keeps source-resolution cropped output", async () => {
    const harness = artworkHarness({ transparentBorder: true });
    const normalize = harness.load("./normalize-artwork-display-src").default;
    const task = normalize("data:image/png;base64,transparent-border");
    await harness.finish();
    await task;
    // Center half of a 4096px source stays 2048px, not analysis size (128px).
    assert.deepEqual(harness.outputs, [{ width: 2048, height: 2048 }]);
    assert.equal(harness.metrics().active, 0);
});

test("decode failures release all image handles and allow queued work to finish", async () => {
    const harness = artworkHarness({ loadFailure: true });
    const normalize = harness.load("./normalize-artwork-display-src").default;
    const optimize = harness.load("./optimize-artwork-data-url").default;
    const sources = Array.from({ length: 8 }, (_, index) => `data:image/png;base64,${index}${"x".repeat(30_000)}`);
    const tasks = sources.map((source, index) => index % 2 ? normalize(source) : optimize(source));
    await harness.finish();
    assert.deepEqual(await Promise.all(tasks), sources);
    assert.equal(harness.metrics().active, 0);
    assert.ok(harness.images.every((image) => !image.onload && !image.onerror));
});

test("opaque JPEG normalization does not decode an image just to inspect alpha", async () => {
    const harness = artworkHarness();
    const normalize = harness.load("./normalize-artwork-display-src").default;
    const source = "data:image/jpeg;base64,/9j/opaque-cover";
    const task = normalize(source);
    await harness.finish();
    assert.equal(await task, source);
    assert.equal(harness.metrics().created, 0);
});

test("thousands of oversized waiting sources fall back without retaining jobs", async () => {
    const harness = artworkHarness();
    const processArtwork = harness.load("./artwork-processing-queue").default;
    const releases = [];
    let entered = 0;
    let fallbacks = 0;
    const tasks = Array.from({ length: 2000 }, (_, index) => processArtwork(() => {
        entered++;
        return new Promise((resolve) => releases.push(() => resolve(`processed-${index}`)));
    }, {
        retainedBytes: 20 * 1024 * 1024,
        fallback: () => { fallbacks++; return `original-${index}`; },
    }));
    await new Promise(setImmediate);
    assert.equal(entered, 2);
    assert.equal(fallbacks, 1998);
    releases.splice(0).forEach((release) => release());
    const results = await Promise.all(tasks);
    assert.equal(results.length, 2000);
    assert.equal(results.at(-1), "original-1999");
    assert.equal(await processArtwork(async () => "recovered", {
        retainedBytes: 1,
        fallback: () => "unexpected-overload",
    }), "recovered");
});
