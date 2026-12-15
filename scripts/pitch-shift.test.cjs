const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const Module = require("node:module");
const ts = require("typescript");
require("./register-test-aliases.cjs");
const pitch = require("../src/renderer/core/track-player/controller/pitch-shifter.ts");
assert.equal(pitch.normalizePitchSemitones(NaN), 0);
assert.equal(pitch.normalizePitchSemitones(-99), -12);
assert.equal(pitch.normalizePitchSemitones(99), 12);
assert.equal(pitch.normalizePitchSemitones(2.6), 3);
assert.equal(pitch.semitonesToPitchRatio(-12), 0.5);
assert.equal(pitch.semitonesToPitchRatio(12), 2);

// Execute the actual worklet against a sine wave, checking dry identity and pitch.
let Processor;
vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../src/renderer/core/track-player/controller/pitch-shifter.worklet.js"), "utf8"), {
    AudioWorkletProcessor: class { port = {}; }, sampleRate: 48000, Float32Array, Math,
    registerProcessor(name, type) { assert.equal(name, pitch.PITCH_SHIFTER_PROCESSOR_NAME); Processor = type; },
});
function render(semitones) {
    const processor = new Processor();
    const result = [];
    for (let block = 0; block < 200; block++) {
        const input = Float32Array.from({ length: 128 }, (_, i) => Math.sin(2 * Math.PI * 440 * (block * 128 + i) / 48000));
        const output = new Float32Array(128);
        assert.equal(processor.process([[input]], [[output]], { semitones: [semitones] }), true);
        if (semitones === 0) assert.deepEqual(output, input);
        if (block >= 150) result.push(...output);
    }
    assert.ok(result.every(Number.isFinite));
    return result;
}
render(0);
const shifted = render(12);
function power(frequency) {
    let real = 0, imaginary = 0;
    shifted.forEach((sample, index) => {
        real += sample * Math.cos(2 * Math.PI * frequency * index / 48000);
        imaginary += sample * Math.sin(2 * Math.PI * frequency * index / 48000);
    });
    return real ** 2 + imaginary ** 2;
}
assert.ok(power(880) > power(440) * 10, "octave pitch shifts the signal independently of playback speed");

const prepared = [], released = [], snapshots = [];
let prepare = async (request) => ({ url: `bakamusic-stream://media/${request.sourceId}/${request.decode ? "decoded" : "original"}`, mode: request.decode ? "rust" : "chromium" });
function mock(file, value) {
    const filename = require.resolve(file);
    require.cache[filename] = { id: filename, filename, loaded: true, exports: value };
}
mock("../src/shared/native-playback/renderer.ts", { __esModule: true, default: {
    prepareSource(request) { prepared.push(request); return prepare(request); },
    async releaseSource(sourceId) { released.push(sourceId); },
    async publishSnapshot(snapshot) { snapshots.push(snapshot); },
} });
const timings = [];
mock("../src/shared/logger/renderer.ts", { __esModule: true, default: {
    logInfo() {}, logError() {}, logPerf(message) { timings.push(message); },
} });
mock("../src/renderer/utils/default-album-cover.ts", { getDefaultAlbumCover: () => "cover.png" });
// Excite one speaker at a time. Only intended destinations may receive it.
function activeChannels(width, outputs, source, shift, processor = new Processor()) {
    const input = Array.from({ length: width }, (_, i) => new Float32Array(128).fill(i === source ? 0.25 : 0));
    const out = Array.from({ length: outputs }, () => new Float32Array(128));
    for (let block = 0; block < (shift ? 24 : 1); block++) {
        processor.process([input], [out], { semitones: [shift] });
    }
    return out.flatMap((ch, i) => ch.some(v => Math.abs(v) > 0.001) ? [i] : []);
}
for (const width of [1, 2, 6, 8, 12]) {
    for (let i = 0; i < width; ++i) {
        assert.deepEqual(activeChannels(width, width, i, 4), [i]);
        assert.deepEqual(activeChannels(width, 2, i, -3),
            width === 1 || i === 2 || i === 3 ? [0, 1] : [i % 2]);
    }
}
assert.deepEqual(activeChannels(12, 8, 11, 3), [5]);
assert.deepEqual(activeChannels(12, 6, 6, 0), [4]);
assert.deepEqual(activeChannels(6, 12, 4, 0), [6]);
assert.deepEqual(activeChannels(2, 12, 0, 0), [0]);
const loud = Array.from({ length: 12 }, () => new Float32Array(128).fill(0.9));
const folded = [new Float32Array(128), new Float32Array(128)];
new Processor().process([loud], [folded], { semitones: [0] });
assert.ok(folded.every(ch => ch.every(v => v > 0.9 && v <= 1)), "linked fold gain bounds correlated peaks");
const reused = new Processor();
activeChannels(12, 12, 2, 4, reused);
reused.port.onmessage({ data: "reset" });
assert.deepEqual(activeChannels(12, 12, -1, 4, reused), []);
activeChannels(12, 12, 2, 4, reused);
assert.deepEqual(activeChannels(12, 12, -1, 0, reused), []);
assert.deepEqual(activeChannels(2, 12, 1, 3, reused), [1]);

let audio, context, worklet;
class FakeAudio {
    constructor() { audio = this; this.src = ""; this.volume = 1; this.playbackRate = 1; this.currentTime = 0; this.duration = NaN; this.readyState = 0; this.paused = true; }
    pause() { this.paused = true; this.onpause?.(); }
    async play() { if (this.playError) throw this.playError; this.paused = false; this.onplaying?.(); }
    load() { this.readyState = 0; }
    removeAttribute() { this.src = ""; }
    async setSinkId(id) { this.sink = id; }
}
class FakeContext {
    constructor() { context = this; this.state = "running"; this.currentTime = 1; this.destination = { maxChannelCount: 12, channelCount: 2 }; this.audioWorklet = { async addModule() {} }; }
    createMediaElementSource() { return { connect(node) { return node; }, disconnect() {} }; }
    async resume() { this.state = "running"; }
    async close() { this.state = "closed"; }
    async setSinkId(id) { this.sink = id; }
}
global.Audio = FakeAudio;
global.AudioContext = FakeContext;
global.AudioWorkletNode = class {
    constructor(_ctx, _name, options) { worklet = this; this.options = options; this.messages = []; this.port = { postMessage: msg => this.messages.push(msg) }; this.parameters = new Map([["semitones", { setValueAtTime: (value) => { this.pitch = value; } }]]); }
    connect() { return this; }
    disconnect() {}
};
global.MediaMetadata = class { constructor(value) { Object.assign(this, value); } };
global.HTMLMediaElement = { HAVE_FUTURE_DATA: 3 };
Object.defineProperty(global, "navigator", { configurable: true, value: {
    mediaSession: {}, mediaDevices: { async enumerateDevices() { return [{ kind: "audiooutput", deviceId: "default" }]; }, addEventListener() {}, removeEventListener() {} },
} });
let activeHls, forwardedResponse;
class FakeLoader {
    load(context, _config, callbacks) {
        forwardedResponse = { url: context.url };
        callbacks.onSuccess(forwardedResponse, {}, context, {
            getResponseHeader: () => "https://redirect.test/folder/master.m3u8",
        });
    }
    abort() {}
    destroy() {}
}
class FakeHls {
    static isSupported() { return true; }
    constructor(options) { activeHls = this; this.Loader = options.loader; }
    attachMedia() {}
    detachMedia() {}
    destroy() {}
    on() {}
    loadSource(url) { this.url = url; }
}
const moduleLoad = Module._load;
Module._load = function(request, ...args) {
    if (request === "hls.js") return { __esModule: true, default: FakeHls, XhrLoader: FakeLoader, Events: {} };
    return moduleLoad.call(this, request, ...args);
};
const filename = path.join(__dirname, "../src/renderer/core/track-player/controller/audio-controller.ts");
const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8").replaceAll("import.meta.url", JSON.stringify(require("node:url").pathToFileURL(filename).href)), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true } }).outputText;
const loaded = new Module(filename, module);
loaded.filename = filename;
loaded.paths = Module._nodeModulePaths(path.dirname(filename));
loaded._compile(compiled, filename);
const AudioController = loaded.exports.default;
const { PlayerState } = require("../src/common/constant.ts");
const flush = () => new Promise((resolve) => setImmediate(resolve));
const track = { id: "one", platform: "test", title: "One", artist: "Artist" };
(async () => {
    // Chromium can emit error and reject play() for the same unsupported MP4.
    for (const late of [false, true]) {
        const controller = new AudioController();
        const failures = [];
        controller.onError = (_, error) => failures.push(error);
        controller.setTrackSource({ url: "https://example.test/audio.mp4" }, track);
        await flush();
        let rejectPlay;
        audio.play = () => new Promise((_, reject) => { rejectPlay = reject; });
        controller.play();
        delete audio.play;
        audio.error = { message: "unsupported codec" };
        audio.onerror();
        if (late) await flush();
        rejectPlay(Object.assign(new Error("unsupported codec"), { name: "NotSupportedError" }));
        await flush();
        assert.deepEqual(failures, [], "the original play rejection must not fail Rust playback");
        assert.match(audio.src, /decoded$/);
        assert.equal(audio.paused, false);
        audio.error = { message: "invalid PCM" };
        audio.onerror();
        assert.deepEqual(failures.map(error => error.message), ["invalid PCM"]);
        controller.destroy();
    }
    prepared.length = 0;
    const player = new AudioController();
    const errors = [];
    player.onError = (...args) => errors.push(args);
    player.setTrackSource({ url: "https://example.test/audio", headers: { Authorization: "token" }, userAgent: "Player" }, track);
    player.seekTo(23);
    player.setSpeed(1.5);
    player.play();
    await flush();
    assert.equal(audio.paused, false);
    assert.equal(prepared.at(-1).headers.Authorization, "token");
    assert.equal(prepared.at(-1).headers["user-agent"], "Player");
    audio.readyState = 3; audio.duration = 100; audio.onloadedmetadata();
    assert.equal(audio.currentTime, 23, "seek requested before source readiness survives loading");
    audio.seeking = true;
    player.seekTo(41);
    player.seekTo(57);
    player.seekTo(64);
    assert.equal(audio.currentTime, 23, "do not interrupt a pending seek on every update");
    audio.seeking = false;
    audio.onseeked();
    assert.equal(audio.currentTime, 64, "only the final queued position is applied");
    audio.onseeked();
    audio.currentTime += 0.1;
    audio.ontimeupdate();
    assert.equal(timings.length, 1);
    assert.match(timings[0], /seeked=.*progress=/);
    audio.seeking = true;
    player.seekTo(19);
    player.seekTo(23);
    audio.seeking = false;
    await player.setSinkId("device");
    player.setPitch(7);
    await flush();
    assert.equal(worklet.pitch, 7);
    assert.equal(audio.playbackRate, 1.5);
    assert.equal(audio.preservesPitch, true);
    assert.equal(context.sink, "device");
    assert.equal(context.destination.channelCount, 12);
    assert.deepEqual(worklet.options.outputChannelCount, [12]);
    const old = worklet;
    const staleError = old.onprocessorerror;
    context.destination.maxChannelCount = 2;
    await player.setSinkId("headphones");
    assert.notEqual(worklet, old);
    staleError();
    assert.equal(player.pitchShifterFailed, false);
    assert.equal(worklet.pitch, 7);
    assert.deepEqual(worklet.options.outputChannelCount, [2]);
    audio.onseeking();
    assert.equal(worklet.messages.at(-1), "reset");
    player.setPitch(0);
    await flush();
    assert.equal(worklet.pitch, 0);
    worklet.messages.length = 0;
    audio.error = { message: "unsupported codec" }; audio.onerror();
    await flush();
    assert.equal(prepared.at(-1).decode, true);
    assert.equal(worklet.messages.at(-1), "reset");
    assert.equal(audio.paused, false, "fallback retains playback intent");
    audio.readyState = 3; audio.onloadedmetadata();
    assert.equal(audio.currentTime, 23, "fallback retains playback position");
    audio.onerror(); await flush();
    assert.equal(errors.length, 1, "failed Rust fallback reports failure once without retrying");
    assert.equal(prepared.filter((request) => request.decode).length, 1);
    player.reset();
    assert.equal(player.playerState, PlayerState.None);
    assert.equal(player.hasSource, false);

    // A retiring timer must never move a replacement track.
    player.setTrackSource({ url: "https://example.test/retired" }, track);
    await flush();
    audio.readyState = 3;
    audio.seeking = true;
    player.seekTo(43);
    player.reset();
    audio.seeking = false;
    let resolveOld;
    prepare = (request) => request.url.includes("slow") ? new Promise((resolve) => { resolveOld = resolve; }) : Promise.resolve({ url: "new-url", mode: "chromium" });
    player.setTrackSource({ url: "https://example.test/slow" }, track);
    const oldId = prepared.at(-1).sourceId;
    player.setTrackSource({ url: "https://example.test/new" }, track);
    await flush();
    resolveOld({ url: "stale-url", mode: "chromium" }); await flush();
    assert.equal(audio.src, "new-url");
    audio.currentTime = 0;
    audio.readyState = 3;
    audio.onloadedmetadata();
    await new Promise(resolve => setTimeout(resolve, 80));
    assert.equal(audio.currentTime, 0);
    audio.seeking = true;
    player.seekTo(30);
    player.seekTo(34);
    await new Promise(resolve => setTimeout(resolve, 80));
    assert.equal(audio.currentTime, 34, "slow previous seeks cannot block a new target");
    audio.seeking = false;
    assert.ok(released.includes(oldId), "stale preparations release their registrations");
    audio.playError = Object.assign(new Error("autoplay denied"), { name: "NotAllowedError" });
    player.play(); await flush();
    assert.equal(errors.at(-1)[1].message, "autoplay denied", "play rejection is visible");
    delete audio.playError;
    player.play(); await flush();
    await player.suspendForVideo();
    assert.equal(audio.paused, true);
    assert.equal(player.hasSource, false);
    assert.equal(player.reloadTrack({ autoPlay: false, seekTo: 12 }), true);
    await flush();
    assert.equal(audio.paused, true, "paused restoration does not autoplay");
    const before = snapshots.length;
    audio.ontimeupdate(); audio.ontimeupdate();
    assert.ok(snapshots.length - before <= 1, "progress delivery is coalesced");
    player.setTrackSource({ url: "https://example.test/master.m3u8", headers: { Authorization: "hls-token" } }, track);
    await flush();
    const loader = new activeHls.Loader({});
    let hlsContext;
    loader.load({ url: "https://example.test/segment.ts" }, {}, {
        onSuccess(_response, _stats, original) { hlsContext = original; },
    });
    await flush();
    assert.equal(hlsContext.url, "https://example.test/segment.ts");
    assert.equal(forwardedResponse.url, "https://redirect.test/folder/master.m3u8", "HLS resolves relative URLs against the final upstream redirect");
    assert.equal(prepared.at(-1).headers.Authorization, "hls-token");
    assert.ok(released.includes(prepared.at(-1).sourceId), "completed HLS requests release source tokens");
    let resolveFragment;
    prepare = () => new Promise((resolve) => { resolveFragment = resolve; });
    const pendingLoader = new activeHls.Loader({});
    pendingLoader.load({ url: "https://example.test/pending.ts" }, {}, { onSuccess() { throw new Error("cancelled fragment delivered"); } });
    const fragmentId = prepared.at(-1).sourceId;
    pendingLoader.abort();
    resolveFragment({ url: "cancelled", mode: "chromium" });
    await flush();
    assert.ok(released.filter((id) => id === fragmentId).length >= 2, "late fragment registration is released after cancellation");
    worklet.onprocessorerror();
    assert.equal(player.pitchShifterFailed, true);
    assert.equal(player.pitchShifterNode, null);
    assert.equal(player.pitchSemitones, 0);
    Module._load = moduleLoad;
    player.destroy();
    console.log("Chromium playback and pitch behavioral tests passed.");
})().catch((error) => { console.error(error); process.exitCode = 1; });
