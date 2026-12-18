const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const ts = require("typescript");

const root = path.resolve(__dirname, "..");
const provider = {
    id: "cc.baka.kg", platform: "cc.baka.kg",
    hash: "cc.baka.kg", name: "Recognition fixture", kind: "provider",
    capabilities: ["recognition.identify", "entities.get", "media.resolve"],
};
function deferred() {
    let resolve;
    let reject;
    const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
    return { promise, resolve, reject };
}
async function flush() {
    for (let index = 0; index < 16; index++) await Promise.resolve();
}

// The browser devices and preload transport are mocked; selection, V2 facade,
// result binding, quality fallback and the playback source cache are production code.
function harness(options = {}) {
    const timers = new Map();
    const contexts = [];
    const streams = [];
    const requests = [];
    const errors = [];
    const config = { "playMusic.defaultQuality": "320k", "playMusic.whenQualityMissing": "lower" };
    let updatePlugins;
    let captureCalls = 0;
    let timerId = 0;
    let operation = options.operation ?? (async (_delegate, capability, request) => {
        if (capability === "recognition.identify") return { candidates: [] };
        if (capability === "entities.get") return { ...request.entity, title: "Full title", hash: "track-hash" };
        if (capability === "media.resolve") return { url: "https://example.test/audio" };
        throw new Error("Unexpected capability: " + capability);
    });
    const bridge = {
        onPluginUpdated(callback) { updatePlugins = callback; },
        onRegistryUpdated() {},
        onPlaybackLogAppended() { return () => undefined; },
        async invoke(delegate, capability, request) {
            requests.push({ delegate, capability, request });
            return { ok: true, value: await operation(delegate, capability, request) };
        },
    };
    function stream(hasAudio = true) {
        const tracks = [{ stops: 0, stop() { this.stops++; } }, { stops: 0, stop() { this.stops++; } }];
        const value = { getTracks: () => tracks, getAudioTracks: () => hasAudio ? tracks.slice(0, 1) : [] };
        streams.push(value);
        return value;
    }
    const navigator = {
        mediaDevices: {
            getUserMedia() { return Promise.resolve(stream()); },
            getDisplayMedia() {
                captureCalls++;
                return options.getDisplayMedia ? options.getDisplayMedia(stream) : Promise.resolve(stream(options.hasAudio));
            },
        },
    };
    class AudioContext {
        constructor() {
            if (options.constructorError) throw new Error("AudioContext failed");
            this.sampleRate = 48000;
            this.destination = {};
            this.closed = 0;
            contexts.push(this);
        }
        node() { return { connect() {}, disconnect() {}, gain: { value: 1 } }; }
        createMediaStreamSource() { return this.node(); }
        createScriptProcessor() { this.processor = this.node(); return this.processor; }
        createGain() { return this.node(); }
        resume() { return options.resume?.promise ?? Promise.resolve(); }
        close() { this.closed++; return Promise.resolve(); }
    }
    const window = {
        "@shared/plugin-manager": bridge,
        AudioContext,
        setTimeout(callback) { const id = ++timerId; timers.set(id, callback); return id; },
        clearTimeout(id) { timers.delete(id); },
    };
    const cache = new Map();
    const mocks = {
        "@shared/app-config/renderer": { getConfig: key => config[key], onConfigUpdate() {} },
        "@/hooks/useAppConfig": () => undefined,
        "@shared/logger/renderer": { logInfo() {}, logError(...args) { errors.push(args); } },
        "@shared/i18n/renderer": { i18n: { t: key => key } },
    };
    function load(relative) {
        const file = path.resolve(root, relative);
        if (cache.has(file)) return cache.get(file).exports;
        const module = { exports: {} };
        cache.set(file, module);
        const code = ts.transpileModule(fs.readFileSync(file, "utf8"), {
            fileName: file,
            compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true },
        }).outputText;
        new Function("require", "module", "exports", "window", "navigator", code)(name => {
            if (Object.hasOwn(mocks, name)) return mocks[name];
            const local = name.startsWith("@/") ? path.join(root, "src", name.slice(2))
                : name.startsWith("@shared/") ? path.join(root, "src/shared", name.slice(8))
                    : name.startsWith("@renderer/") ? path.join(root, "src/renderer", name.slice(10))
                        : name.startsWith(".") ? path.resolve(path.dirname(file), name) : null;
            return local ? load(fs.existsSync(local + ".ts") ? local + ".ts" : local) : require(name);
        }, module, module.exports, window, navigator);
        return module.exports;
    }
    const recognition = load("src/renderer/utils/song-recognition.ts");
    const bindings = load("src/renderer/core/track-player/plugin-media.ts");
    updatePlugins(options.plugins ?? [provider]);
    return {
        recognition, bindings, contexts, streams, requests, timers, errors,
        setOperation(next) { operation = next; },
        get captureCalls() { return captureCalls; },
        async finishCapture(samples = new Float32Array(144000).fill(1).fill(-1,6)) {
            await flush();
            const context = contexts.at(-1);
            if (samples) context.processor.onaudioprocess({ inputBuffer: { getChannelData: () => samples } });
            if (!timers.size) { await flush(); await flush(); return; }
            const [id, callback] = [...timers][0];
            timers.delete(id);
            callback();
            await flush();
        },
    };
}

test("checks recognition availability before opening the system sharing dialog", async () => {
    const h = harness({ plugins: [] });
    await assert.rejects(h.recognition.recognizeSystemAudio(), /song_recognition.no_plugin/);
    assert.equal(h.captureCalls, 0);
});

test("cancels a pending sharing dialog and stops a late stream", async () => {
    const chooser = deferred();
    let makeStream;
    const h = harness({ getDisplayMedia(create) { makeStream = create; return chooser.promise; } });
    const pending = h.recognition.recognizeSystemAudio();
    const rejected = assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    h.recognition.cancelRecognizeSystemAudio();
    await rejected;
    chooser.resolve(makeStream());
    await flush();
    assert.ok(h.streams[0].getTracks().every(track => track.stops === 1));
    assert.equal(h.contexts.length, 0);
    assert.equal(h.requests.length, 0);
});

test("cancels during context resume without waiting and does not restart its timer", async () => {
    const resume = deferred();
    const h = harness({ resume });
    const pending = h.recognition.recognizeSystemAudio();
    const rejected = assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    await flush();
    h.recognition.cancelRecognizeSystemAudio();
    await rejected;
    assert.equal(h.contexts[0].closed, 1);
    resume.resolve();
    await flush();
    assert.equal(h.timers.size, 0);
    assert.equal(h.requests.length, 0);
});

test("cleans up tracks on missing audio, constructor and resume failures", async () => {
    for (const options of [{ hasAudio: false }, { constructorError: true }, { resume: { promise: Promise.resolve().then(() => { throw new Error("resume failed"); }) } }]) {
        const h = harness(options);
        await assert.rejects(h.recognition.recognizeSystemAudio());
        assert.ok(h.streams[0].getTracks().every(track => track.stops === 1));
        assert.ok(h.contexts.every(context => context.closed === 1));
        assert.equal(h.timers.size, 0);
    }
});

test("rejects empty capture rather than submitting fabricated silence", async () => {
    const h = harness();
    const rejected = assert.rejects(h.recognition.recognizeSystemAudio(), /song_recognition.empty_audio/);
    await h.finishCapture(null);
    await rejected;
    assert.equal(h.requests.length, 0);
    assert.equal(h.contexts[0].closed, 1);
});

test("sends 8kHz mono signed PCM through V2 and preserves typed canonical identities", async () => {
    const h = harness();
    h.setOperation(async (_delegate, capability, request) => {
        if (capability === "recognition.identify") return { candidates: [
            { id: 7, platform: provider.id, title: "Numeric", artist: "Singer", confidence: 0.4 },
            { id: 7, platform: provider.id, title: "Best", artist: "Singer", confidence: 0.9 },
            { id: "7", platform: provider.id, title: "String", artist: "Singer", confidence: 0.8 },
            { id: "invalid", title: "", confidence: 1 },
        ] };
        if (capability === "entities.get") return { ...request.entity, id: "must-not-replace-id", platform: "untrusted", title: "Full title", hash: "track-hash" };
        if (capability === "media.resolve") return { url: "https://example.test/audio" };
        throw new Error("Unexpected operation");
    });
    const pending = h.recognition.recognizeSystemAudio();
    await h.finishCapture();
    const matches = await pending;
    assert.deepEqual(matches.map(match => match.musicItem.id), [7, "7"]);
    assert.deepEqual(h.requests[0], {
        delegate: provider, capability: "recognition.identify",
        request: { payload: { audioBase64: Buffer.concat([Buffer.from([255,127]),Buffer.alloc(47998,Buffer.from([0,128]))]).toString("base64"), format: "s16le", sampleRate: 8000, channels: 1 } },
    });
    assert.equal(matches[0].musicItem.platform, provider.id);
    assert.equal(matches[0].musicItem.title, "Full title");
    assert.equal(h.bindings.getMediaPluginDelegate(matches[0].musicItem).id, provider.id);
    assert.equal(matches[0].hydrated, true);
    assert.equal(matches[1].hydrated, undefined);
    assert.equal(h.requests.filter(request => request.capability === "entities.get").length, 1);
    assert.equal(h.bindings.getPrefetchedMediaSource(matches[0].musicItem, ["320k"]).mediaSource.url, "https://example.test/audio");
    await h.recognition.prepareRecognizeMatchForPlayback(matches[0]);
    assert.equal(h.requests.length, 3, "prepared matches reuse the prefetched source");
    await h.recognition.prepareRecognizeMatchForPlayback(matches[1]);
    assert.equal(h.requests.length, 5, "other candidates hydrate lazily");
});

test("cancellation during recognition propagates without invoking another provider", async () => {
    const identify = deferred();
    const h = harness({ plugins: [provider, { ...provider, id: "cc.baka.kw", platform: "cc.baka.kw" }], operation: () => identify.promise });
    const pending = h.recognition.recognizeSystemAudio();
    const rejected = assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    await h.finishCapture();
    h.recognition.cancelRecognizeSystemAudio();
    identify.resolve({ candidates: [] });
    await rejected;
    assert.equal(h.requests.length, 1);
    assert.equal(h.errors.length, 0, "cancellation is not a plugin error");
});

test("the selected service failure never forwards audio to another provider", async () => {
    const serviceError = new Error("Recognition service unavailable");
    const h = harness({
        plugins: [provider, { ...provider, id: "cc.baka.kw", platform: "cc.baka.kw" }],
        operation: async () => { throw serviceError; },
    });
    const rejected = assert.rejects(h.recognition.recognizeSystemAudio(), error => error === serviceError);
    await h.finishCapture();
    await rejected;
    assert.equal(h.requests.length, 1);
    assert.equal(h.errors.length, 1);
});

test("no match does not trigger another source", async () => {
    const h = harness({
        plugins: [provider, { ...provider, id: "cc.baka.kw", platform: "cc.baka.kw" }],
        operation: async delegate => {
            if (delegate.id === provider.id) return { candidates: [] };
            throw new Error("Another service failed");
        },
    });
    const pending = h.recognition.recognizeSystemAudio();
    await h.finishCapture();
    assert.deepEqual(await pending, []);
    assert.equal(h.errors.length, 0);
});

test("only the selected source is hydrated", async () => {
    const h = harness({
        plugins: [provider, { ...provider, id: "cc.baka.kw", platform: "cc.baka.kw" }],
        operation: async (delegate, capability, request) => {
            if (capability === "recognition.identify") {
                if (delegate.id !== provider.id) throw new Error("Another service failed");
                return { candidates: [{ id: "track", title: "Matched" }] };
            }
            return capability === "entities.get" ? request.entity : { url: "https://example.test/audio" };
        },
    });
    const pending = h.recognition.recognizeSystemAudio();
    await h.finishCapture();
    const matches = await pending;
    assert.equal(matches.length, 1);
    assert.equal(matches[0].musicItem.id, "track");
    assert.equal(matches[0].hydrated, true);
    assert.equal(h.errors.length, 0);
});

test("malformed recognition responses are failures rather than valid no-match", async () => {
    const h = harness({ operation: async () => ({ candidates: null }) });
    const rejected = assert.rejects(h.recognition.recognizeSystemAudio(), /song_recognition.failed/);
    await h.finishCapture();
    await rejected;
});

test("a superseding recognition stops the previous capture and survives its late chooser", async () => {
    const chooser = deferred();
    let makeStream;
    let calls = 0;
    const h = harness({ getDisplayMedia(create) { makeStream = create; return ++calls === 1 ? chooser.promise : Promise.resolve(create()); } });
    const rejected = assert.rejects(h.recognition.recognizeSystemAudio(), error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    const current = h.recognition.recognizeSystemAudio();
    await rejected;
    chooser.resolve(makeStream());
    await flush();
    assert.ok(h.streams[1].getTracks().every(track => track.stops === 1));
    await h.finishCapture();
    assert.deepEqual(await current, []);
    assert.equal(h.requests.length, 1);
});

test("cancelled metadata hydration cannot resolve or cache a playback source", async () => {
    const metadata = deferred();
    const h = harness({ operation: async (_delegate, capability) => capability === "recognition.identify"
        ? { candidates: [{ id: "track", title: "Track" }] } : metadata.promise });
    const pending = h.recognition.recognizeSystemAudio();
    const rejected = assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    await h.finishCapture();
    h.recognition.cancelRecognizeSystemAudio();
    metadata.resolve({ title: "Metadata" });
    await rejected;
    assert.deepEqual(h.requests.map(request => request.capability), ["recognition.identify", "entities.get"]);
});

test("cancelled or invalidated source hydration cannot populate playback cache", async () => {
    for (const cancel of [true, false]) {
        const source = deferred();
        const item = { id: "track", title: "Track", platform: provider.id };
        const h = harness({ operation: async (_delegate, capability) => capability === "recognition.identify"
            ? { candidates: [item] } : capability === "entities.get" ? item : source.promise });
        const pending = h.recognition.recognizeSystemAudio();
        const result = cancel ? assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED) : pending;
        await h.finishCapture();
        if (cancel) h.recognition.cancelRecognizeSystemAudio();
        else h.bindings.invalidatePrefetchedMediaSources();
        source.resolve({ url: "https://example.test/stale" });
        const matches = await result;
        if (!cancel) assert.equal(matches[0].hydrated, false);
        assert.equal(h.bindings.getPrefetchedMediaSource(h.bindings.bindMediaToPlugin(item, provider), ["320k"]), null);
    }
});

test("unsuccessful hydration remains retryable and quality fallback shares playback order", async () => {
    const h = harness();
    const item = { musicItem: h.bindings.bindMediaToPlugin({ id: "track", title: "Track", platform: provider.id }, provider), platform: provider.id, confidence: 1 };
    h.setOperation(async (_delegate, capability) => capability === "entities.get" ? null : null);
    const first = await h.recognition.prepareRecognizeMatchForPlayback(item);
    assert.equal(first.hydrated, false);
    h.requests.length = 0;
    h.setOperation(async (_delegate, capability, request) => capability === "media.resolve" && request.quality === "128k" ? { url: "https://example.test/fallback" } : null);
    const next = await h.recognition.prepareRecognizeMatchForPlayback(first);
    assert.equal(next.hydrated, true);
    assert.deepEqual(h.requests.filter(request => request.capability === "media.resolve").map(request => request.request.quality), ["320k", "192k", "128k"]);
    assert.equal(h.bindings.getPrefetchedMediaSource(next.musicItem, ["320k", "192k", "128k"]).quality, "128k");
});

test("lazy playback hydration is also invalidated when recognition is cancelled", async () => {
    const metadata = deferred();
    const h = harness({ operation: () => metadata.promise });
    const match = { musicItem: h.bindings.bindMediaToPlugin({ id: "track", platform: provider.id, title: "Track" }, provider), platform: provider.id, confidence: 1 };
    const pending = h.recognition.prepareRecognizeMatchForPlayback(match);
    const rejected = assert.rejects(pending, error => error.message === h.recognition.RECOGNIZE_CANCELLED);
    h.recognition.cancelRecognizeSystemAudio();
    metadata.resolve(match.musicItem);
    await rejected;
    assert.equal(h.requests.length, 1);
});

// Execute the modal's production hook setup and handlers with controlled hooks.
// Omitting the JSX makes race tests independent from rendering or CSS internals.
function modalHarness() {
    const file = path.join(root, "src/renderer/components/Modal/templates/SongRecognition/index.tsx");
    const source = ts.createSourceFile(file, fs.readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const component = source.statements.find(statement => ts.isFunctionDeclaration(statement) && statement.name.text === "SongRecognition");
    const setup = component.body.statements.slice(0, component.body.statements.findIndex(statement => statement.getText(source).startsWith("if (popup === undefined)"))).map(statement => statement.getText(source)).join("\n");
    const code = ts.transpileModule(`function render() { ${setup}\nreturn { startRecognition, stopRecognition, playMatch }; }`, {
        compilerOptions: { target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const states = [];
    const operation = { current: 0 };
    const recognitions = [];
    const preparations = [];
    const played = [];
    let hidden = 0;
    let stateIndex;
    let unmount;
    const scope = {
        useTranslation: () => ({ t: key => key }),
        useState(initial) {
            const index = stateIndex++;
            if (states.length <= index) states[index] = initial;
            return [states[index], value => { states[index] = typeof value === "function" ? value(states[index]) : value; }];
        },
        useRef: () => operation,
        useEffect(effect, dependencies) {
            if (!dependencies.length && !unmount) unmount = effect();
        },
        recognitionProviders: () => [provider],
        recognitionSeconds: () => 3,
        releaseRecognitionStream() {},
        useRecognitionWindow: () => ({}),
        window: {},
        localStorage: { getItem: () => null, setItem() {} },
        recognizeSystemAudio() { const pending = deferred(); recognitions.push(pending); return pending.promise; },
        prepareRecognizeMatchForPlayback() { const pending = deferred(); preparations.push(pending); return pending.promise; },
        cancelRecognizeSystemAudio() {},
        RECOGNIZE_CANCELLED: "cancelled",
        RECOGNIZE_MAX_SECONDS: 10,
        trackPlayer: { async playMusic(item) { played.push(item); } },
        hideModal() { hidden++; },
    };
    const render = new Function(...Object.keys(scope), code + "\nreturn render;")(...Object.values(scope));
    return {
        states, recognitions, preparations, played,
        render() { stateIndex = 0; return render(); },
        unmount() { unmount(); },
        get hidden() { return hidden; },
    };
}

test("modal ignores stale recognition completion after cancel, restart and unmount", async () => {
    const h = modalHarness();
    let modal = h.render();
    const first = modal.startRecognition();
    modal.stopRecognition();
    modal = h.render();
    const second = modal.startRecognition();
    h.recognitions[0].resolve([{ musicItem: { id: "stale" } }]);
    await first;
    assert.equal(h.states[0], "recording");
    assert.deepEqual(h.states[2], []);
    h.recognitions[1].resolve([{ musicItem: { id: "current" } }]);
    await second;
    assert.equal(h.states[0], "success");
    assert.equal(h.states[2][0].musicItem.id, "current");
    modal = h.render();
    const third = modal.startRecognition();
    h.unmount();
    h.recognitions[2].reject(new Error("late failure"));
    await third;
    assert.equal(h.states[0], "recording", "unmounted completion must not update React state");
    assert.equal(h.states[3], "");
});

test("modal ignores stale lazy playback hydration after a new recognition starts", async () => {
    const h = modalHarness();
    const modal = h.render();
    const match = { platform: provider.id, musicItem: { id: "track", title: "Track" } };
    const playback = modal.playMatch(match);
    const recognition = modal.startRecognition();
    h.preparations[0].resolve(match);
    await playback;
    assert.deepEqual(h.played, []);
    assert.equal(h.hidden, 0);
    assert.equal(h.states[4], null, "an old preparation must not reset the current operation");
    h.recognitions[0].resolve([]);
    await recognition;
    assert.equal(h.states[0], "failed");
    assert.equal(h.states[3], "song_recognition.no_result");
});

test("QQ microphone uses exactly six seconds, trimming the last block", async () => {
    const qq = { ...provider, id: "cc.baka.qq", platform: "cc.baka.qq" };
    const h = harness({plugins:[provider, qq]});
    const pending = h.recognition.recognizeSystemAudio({id:qq.id, source:"mic"});
    await h.finishCapture(new Float32Array(290000).fill(.25));
    await pending;
    assert.equal(h.captureCalls,0);
    assert.equal(h.requests.length,1);
    assert.equal(h.requests[0].delegate.id,qq.id);
    assert.equal(Buffer.from(h.requests[0].request.payload.audioBase64,"base64").length,96000);
});
test("exclude QQ-K and reject short or silent recordings", async () => {
    const h=harness({plugins:[provider,{...provider,id:"cc.baka.qq-k"}]});
    assert.deepEqual(h.recognition.recognitionProviders().map(v=>v.id),[provider.id]);
    for(const samples of [new Float32Array(120).fill(.3),new Float32Array(144000)]){
        const fail=assert.rejects(h.recognition.recognizeSystemAudio(),/empty_audio/);
        await h.finishCapture(samples);
        await fail;
    }
    assert.equal(h.requests.length,0);
});
test("loopback retries reuse the same stream until the window releases it",async()=>{
    const h=harness();
    for(let i=0;i<2;i++){
        const pending=h.recognition.recognizeSystemAudio({id:provider.id,source:"system",keepAlive:true});
        await h.finishCapture();
        await pending;
    }
    assert.equal(h.captureCalls,1);
    h.recognition.releaseRecognitionStream();
    assert.ok(h.streams[0].getTracks().every(t=>t.stops===1));
});
