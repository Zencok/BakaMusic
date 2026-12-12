/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { performance } = require("node:perf_hooks");
const { EventEmitter } = require("node:events");
const ts = require("typescript");
require("ts-node/register/transpile-only");
require("./register-test-aliases.cjs");
const { DownloadState } = require("../src/common/constant.ts");
const { getMediaPrimaryKey } = require("../src/common/media-util.ts");

function loadDownloader() {
    const filename = path.join(__dirname, "../src/renderer/core/downloader/index.ts");
    const source = fs.readFileSync(filename, "utf8") + `
exports.fixture = { downloadingMusicStore, downloadingTaskStore, downloadingProgress,
    taskControls, removeTasks, handleTaskState,
    setWorker(worker) { downloaderWorker = worker; } };
`;
    const ee = new EventEmitter();
    ee.setMaxListeners(0);
    const microtasks = [];
    const exports = {};
    class Queue {
        constructor(options) {
            Object.assign(this, options);
        }
    }
    const output = ts.transpileModule(source, {
        compilerOptions: {
            module: ts.ModuleKind.CommonJS,
            target: ts.ScriptTarget.ES2022,
            esModuleInterop: true,
        },
    }).outputText;
    vm.runInNewContext(output, {
        exports,
        require(request) {
            if (request === "p-queue") return Queue;
            if (request === "./ee") return { ee, getDownloadStatusEvent: (id) => id };
            if (["@/common/constant", "@/common/audio-transcode", "@/common/media-util", "@/common/store"].includes(request)) {
                return require(request);
            }
            return { __esModule: true, default: {} };
        },
        navigator: { hardwareConcurrency: 4 },
        queueMicrotask: (callback) => microtasks.push(callback),
    }, { filename });
    const fixture = exports.fixture;
    const aborted = [];
    let rejectAbort = false;
    fixture.setWorker({ async abortDownload(id) {
        aborted.push(id);
        if (rejectAbort) throw new Error("abort failed");
    } });
    return {
        ...fixture,
        downloader: exports.default,
        aborted,
        ee,
        failAbort() {
            rejectAbort = true;
        },
        flush() {
            while (microtasks.length) microtasks.shift()();
        },
    };
}

function seed(fixture, states) {
    const items = states.map((state, index) => ({ platform: "fixture", id: String(index) }));
    const controls = items.map((musicItem, index) => {
        const control = { musicItem, runId: 1, releaseCount: 0 };
        control.release = () => control.releaseCount++;
        const id = getMediaPrimaryKey(musicItem);
        fixture.taskControls.set(id, control);
        fixture.downloadingProgress.set(id, { state: states[index] });
        return control;
    });
    fixture.downloadingMusicStore.setValue(items);
    fixture.downloadingTaskStore.setValue(items.map((musicItem, index) => ({
        musicItem, status: { state: states[index] },
    })));
    return { items, controls };
}

async function main() {
    const fixture = loadDownloader();
    const states = [DownloadState.WAITING, DownloadState.DOWNLOADING, DownloadState.PAUSED, DownloadState.ERROR];
    const { items, controls } = seed(fixture, states);
    let publications = 0;
    fixture.downloadingMusicStore.subscribe(() => publications++);
    const events = [];
    items.forEach((item) => fixture.ee.on(getMediaPrimaryKey(item), (status) => events.push(status)));

    await fixture.downloader.clearFailedTasks();
    assert.deepEqual(Array.from(fixture.downloadingMusicStore.getValue()), items.slice(0, 3));
    assert.equal(publications, 1);
    assert.equal(controls[3].runId, 2);
    assert.equal(controls[3].releaseCount, 1);
    fixture.handleTaskState(controls[3], 1, { state: DownloadState.DOWNLOADING });
    assert.equal(fixture.downloadingProgress.has(getMediaPrimaryKey(items[3])), false);
    fixture.flush();
    assert.equal(fixture.downloadingTaskStore.getValue().length, 3);

    fixture.failAbort();
    await fixture.downloader.clearAllTasks();
    assert.equal(publications, 2);
    assert.equal(fixture.downloadingMusicStore.getValue().length, 0);
    assert.equal(fixture.taskControls.size, 0);
    assert.equal(fixture.downloadingProgress.size, 0);
    assert.equal(events.length, 4);
    assert(events.every((status) => status === null));
    assert.equal(fixture.aborted.length, 4);
    assert(controls.every((control) => control.releaseCount === 1 && control.runId === 2));
    fixture.flush();
    assert.equal(fixture.downloadingTaskStore.getValue().length, 0);
    await fixture.downloader.clearAllTasks();
    await fixture.downloader.removeTask(items[0]);
    assert.equal(publications, 2, "empty/missing removals must not publish");

    const duplicates = loadDownloader();
    const duplicateSeed = seed(duplicates, [DownloadState.WAITING]);
    await duplicates.removeTasks([duplicateSeed.items[0], duplicateSeed.items[0], { platform: "missing", id: "none" }]);
    assert.equal(duplicates.aborted.length, 1);
    assert.equal(duplicateSeed.controls[0].releaseCount, 1);

    const single = loadDownloader();
    const singleSeed = seed(single, [DownloadState.PAUSED, DownloadState.ERROR]);
    await single.downloader.removeTask(singleSeed.items[0]);
    assert.equal(single.downloadingMusicStore.getValue()[0], singleSeed.items[1]);
    assert.equal(single.aborted.length, 1);

    for (const failure of ["release", "status"]) {
        const failing = loadDownloader();
        const failingSeed = seed(failing, Array(3).fill(DownloadState.PAUSED));
        const fail = () => {
            throw new Error(`${failure} failed`);
        };
        if (failure === "release") {
            failingSeed.controls[1].release = fail;
        } else {
            failing.ee.on(getMediaPrimaryKey(failingSeed.items[1]), fail);
        }
        let failingPublications = 0;
        failing.downloadingMusicStore.subscribe(() => failingPublications++);
        await assert.rejects(failing.downloader.clearAllTasks(), new RegExp(`${failure} failed`));
        assert.deepEqual(Array.from(failing.downloadingMusicStore.getValue()), [failingSeed.items[1]], "publish successful removals before rejecting");
        assert.equal(failing.aborted.length, 2, "attempt removals after a synchronous callback failure");
        assert.equal(failingPublications, 1);
        assert.equal(failing.taskControls.has(getMediaPrimaryKey(failingSeed.items[0])), false);
        assert.equal(failing.taskControls.has(getMediaPrimaryKey(failingSeed.items[2])), false);
        failing.flush();
    }

    // Execute the actual production paths; timings are diagnostic, notifications deterministic.
    const count = 5000;
    const sequential = loadDownloader();
    const sequentialSeed = seed(sequential, Array(count).fill(DownloadState.PAUSED));
    let sequentialPublications = 0;
    sequential.downloadingMusicStore.subscribe(() => sequentialPublications++);
    const sequentialStart = performance.now();
    await Promise.all(sequentialSeed.items.map((item) => sequential.downloader.removeTask(item)));
    const sequentialMs = performance.now() - sequentialStart;
    const batch = loadDownloader();
    seed(batch, Array(count).fill(DownloadState.PAUSED));
    let batchPublications = 0;
    batch.downloadingMusicStore.subscribe(() => batchPublications++);
    const batchStart = performance.now();
    await batch.downloader.clearAllTasks();
    const batchMs = performance.now() - batchStart;
    assert.equal(sequentialPublications, count);
    assert.equal(batchPublications, 1);
    assert.equal(batch.aborted.length, count);
    console.log(`Download batch clear: ${count} tasks; individual ${sequentialMs.toFixed(1)} ms/${sequentialPublications} publications; batch ${batchMs.toFixed(1)} ms/${batchPublications} publication.`);
}

main().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
