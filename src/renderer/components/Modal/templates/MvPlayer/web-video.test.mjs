import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";
import { finishVideoClose } from "./close-transition.ts";

function deferred() {
    let resolve, reject;
    const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
    return { promise, resolve, reject };
}

function fixture(hostApi, browser = {}, surface = { style: {} }) {
    const output = ts.transpileModule(
        readFileSync(new URL("./web-video.ts", import.meta.url), "utf8"),
        { compilerOptions: { module: ts.ModuleKind.CommonJS } },
    ).outputText;
    const exports = {};
    const events = new Map();
    const video = {
        ownerDocument: browser.document ?? Object.assign(new EventTarget(), { hidden: false }),
        volume: 1, defaultPlaybackRate: 1, playbackRate: 1, currentTime: 0,
        paused: true, readyState: 0, style: {}, plays: 0,
        pause() { this.paused = true; },
        play() { this.paused = false; this.plays++; return Promise.resolve(); },
        load() {}, removeAttribute() {},
        addEventListener(name, callback) { events.set(name, callback); },
        removeEventListener(name, callback) { if (events.get(name) === callback) events.delete(name); },
    };
    vm.runInNewContext(output, {
        exports, require: () => ({ hostApi }), AbortController,
        window: { requestAnimationFrame: () => 0, cancelAnimationFrame() {} },
        fetch: (_url, { signal }) => new Promise((_, reject) => {
            signal.addEventListener("abort", () => reject(signal.reason), { once: true });
        }),
        ...browser,
    });
    const player = exports.createWebVideoPlayer(() => video, () => surface);
    return { player, video, events };
}

const source = { key: "one", url: "https://example.test/video.mp4" };
const open = (player) => player.openVideo({ sourceId: "mv", sources: [source], initialSourceKey: source.key, volume: 0.5 });

function frameFixture({ hidden = false, host = {} } = {}) {
    let scheduled;
    let latest;
    const page = Object.assign(new EventTarget(), { hidden });
    const commands = [];
    const releases = [];
    const requests = [];
    const events = [];
    const draws = [];
    const { player } = fixture({
        videoProxyRegister: async () => ({ id: "proxy", url: "http://fixture/video" }),
        videoProxyRelease: async (id) => { releases.push(id); }, doviProbe: async () => true,
        doviOpen: async () => ({ id: "native", url: "http://fixture/frame" }),
        doviClose: async (id) => { releases.push(id); },
        doviCommand: async (_id, command) => { commands.push(command); },
        ...host,
    }, {
        document: page,
        window: {
            requestAnimationFrame(callback) { assert.equal(scheduled, undefined); scheduled = callback; return 0; },
            cancelAnimationFrame(id) { assert.equal(id, 0); scheduled = undefined; },
        },
        fetch(url, { signal }) {
            const reply = deferred();
            const query = new URL(url).searchParams;
            requests.push({ query, signal, reply });
            if (latest && query.get("since") !== latest.headers.get("x-video-revision")) reply.resolve(latest);
            return reply.promise;
        },
        ImageData: class { constructor(pixels) { this.pixels = pixels; } },
    }, { style: {}, getContext: () => ({ putImageData: (image) => draws.push(...image.pixels) }) });
    player.onVideoEvent((event) => events.push(event.type === "snapshot" ? event.snapshot.state : event.type));
    const tick = () => { const callback = scheduled; scheduled = undefined; callback?.(); };
    const reply = async (snapshot, revision, frame) => {
        const headers = new Map([["x-video-snapshot", JSON.stringify(snapshot)], ["x-video-revision", revision]]);
        if (frame) {
            headers.set("x-frame-width", "1"); headers.set("x-frame-height", "1"); headers.set("x-frame-id", frame);
        }
        latest = { ok: true, status: frame ? 200 : 204, headers,
            arrayBuffer: async () => Uint8Array.of(1, 2, 3, 255).buffer };
        requests.at(-1).reply.resolve(latest);
        await new Promise(setImmediate);
    };
    const hide = (hidden) => { latest = undefined; page.hidden = hidden; page.dispatchEvent(new Event("visibilitychange")); };
    return { player, requests, events, draws, commands, releases, hide, scheduled: () => scheduled, tick, reply };
}

test("unchanged paused and ended video do not request display ticks; seek and resume still deliver", async () => {
    const { player, requests, events, draws, scheduled, tick, reply } = frameFixture();
    await open(player);
    await player.videoCommand({ sourceId: "mv", operation: "pause" });
    await reply({ state: "paused" }, "7");
    for (let index = 0; index < 120; index++) { tick(); await new Promise(setImmediate); }
    assert.equal(scheduled(), undefined);
    assert.equal(requests.length, 2);
    assert.equal(requests[1].query.get("since"), "7");
    assert.deepEqual(events, ["paused"]);
    await player.videoCommand({ sourceId: "mv", operation: "seek", seconds: 5 });
    await reply({ state: "paused", currentTime: 5 }, "8", "3");
    assert.deepEqual(draws, [1, 2, 3, 255]);
    assert.equal(requests.at(-1).query.get("after"), "3");
    assert.equal(requests.at(-1).query.get("since"), "8");
    await player.videoCommand({ sourceId: "mv", operation: "play" });
    await reply({ state: "playing" }, "9");
    assert.equal(typeof scheduled(), "function");
    tick();
    await new Promise(setImmediate);
    await reply({ state: "none", ended: true }, "10");
    assert.equal(scheduled(), undefined);
    assert.equal(requests.at(-1).query.get("since"), "10");
    await player.closeVideo("mv");
    assert.ok(requests.at(-1).signal.aborted);
    await reply({ state: "playing" }, "11", "4");
    assert.deepEqual(draws, [1, 2, 3, 255]);
    assert.deepEqual(events, ["paused", "paused", "playing", "none", "closed"]);
});

test("close cancels the outstanding display callback without waiting for a visible window", async () => {
    const { player, requests, scheduled, tick, reply } = frameFixture();
    await open(player);
    await reply({ state: "playing" }, "1");
    assert.equal(typeof scheduled(), "function");
    await player.closeVideo("mv");
    assert.equal(scheduled(), undefined);
    tick();
    assert.equal(requests.length, 1);
});

test("hidden open needs no paint and visibility changes do not control the audio clock", async () => {
    const { player, requests, events, commands, hide, scheduled, tick, reply } = frameFixture({ hidden: true });
    await open(player);
    assert.equal(requests.length, 0);
    assert.equal(scheduled(), undefined);
    assert.deepEqual(commands.map((command) => command.operation), ["visibility", "play", "volume"]);
    assert.equal(commands[0].visible, false);
    hide(false);
    await new Promise(setImmediate);
    await reply({ state: "playing", currentTime: 50 }, "4", "1");
    assert.equal(player.hasFrame, true);
    hide(false);
    assert.equal(player.hasFrame, true);
    hide(true);
    tick();
    assert.equal(player.hasFrame, false);
    assert.equal(scheduled(), undefined);
    assert.equal(requests.length, 1);
    hide(false);
    await new Promise(setImmediate);
    assert.equal(requests.length, 2);
    await reply({ state: "playing", currentTime: 90 }, "8", "4");
    assert.deepEqual(commands.slice(3).map(({ operation, visible, serial }) => [operation, visible, serial]), [
        ["visibility", true, 2], ["visibility", false, 3], ["visibility", true, 4],
    ]);
    await player.closeVideo("mv");
    hide(true);
    assert.equal(commands.length, 6);
    assert.deepEqual(events, ["playing", "playing", "closed"]);
});

test("a hidden in-flight readback and reordered visibility acknowledgements cannot draw or restart stale polling", async () => {
    const staleShow = deferred();
    const { player, requests, draws, events, hide, reply } = frameFixture({ host: {
        doviCommand: async (_id, command) => { if (command.operation === "visibility" && command.serial === 3) await staleShow.promise; },
    } });
    await open(player);
    const pixels = deferred();
    const reading = deferred();
    requests[0].reply.resolve({ ok: true, status: 200, headers: new Map([
        ["x-video-revision", "1"], ["x-video-snapshot", JSON.stringify({ state: "playing" })],
        ["x-frame-width", "1"], ["x-frame-height", "1"], ["x-frame-id", "1"],
    ]), arrayBuffer: () => { reading.resolve(); return pixels.promise; } });
    await reading.promise;
    hide(true); hide(false); hide(true);
    assert.ok(requests[0].signal.aborted);
    staleShow.resolve();
    pixels.resolve(Uint8Array.of(9, 9, 9, 255).buffer);
    await new Promise(setImmediate);
    assert.equal(requests.length, 1);
    assert.deepEqual(draws, []);
    assert.deepEqual(events, []);
    hide(false);
    await new Promise(setImmediate);
    await reply({ state: "playing", currentTime: 75 }, "5", "2");
    assert.deepEqual(draws, [1, 2, 3, 255]);
    await player.closeVideo("mv");
});

test("fatal native transport and simultaneous dismissal retire once and do not restore before teardown", async () => {
    const stopping = deferred();
    const proxy = deferred();
    const releaseCalls = [];
    const errors = [];
    const { player, requests, events } = frameFixture({ host: {
        doviClose: (id) => { releaseCalls.push(id); return stopping.promise; },
        videoProxyRelease: (id) => { releaseCalls.push(id); return proxy.promise; },
    } });
    player.onVideoEvent((event) => { if (event.type === "error") errors.push(event.error); });
    await open(player);
    requests[0].reply.resolve({ ok: false, status: 502 });
    await new Promise(setImmediate);
    assert.equal(player.ownsSource("mv"), false);
    assert.ok(requests[0].signal.aborted);
    assert.deepEqual(releaseCalls, ["native", "proxy"]);
    const first = player.closeVideo("mv");
    assert.equal(first, player.closeVideo("mv"));
    let restored = 0;
    const dismiss = finishVideoClose(null, null, () => player.closeVideo("mv"), () => { restored++; });
    proxy.resolve();
    await new Promise(setImmediate);
    assert.deepEqual(events, []);
    assert.equal(restored, 0);
    stopping.resolve();
    await Promise.all([first, dismiss]);
    assert.deepEqual(events, ["error", "closed"]);
    assert.match(errors[0], /502/);
    assert.equal(restored, 1);
    assert.deepEqual(releaseCalls, ["native", "proxy"]);
});

test("a terminal native snapshot during startup cancels the pending audio command without a second close", async () => {
    const playing = deferred();
    const command = deferred();
    const stopped = [];
    const { player, events, reply } = frameFixture({ host: {
        doviCommand: async (_id, request) => {
            if (request.operation === "play") { playing.resolve(); await command.promise; }
        },
        doviClose: async (id) => { stopped.push(id); command.reject(new Error("session closed")); },
    } });
    const opening = open(player);
    await playing.promise;
    await reply({ state: "error", error: "decoder unavailable" }, "5");
    await opening;
    await player.closeVideo("mv");
    assert.equal(player.ownsSource("mv"), false);
    assert.deepEqual(stopped, ["native"]);
    assert.deepEqual(events, ["error", "closed"]);
});

test("close honors visible fades but does not wait for paint when hidden or motion is reduced", async () => {
    for (const mode of ["visible", "hidden", "hide-during-fade", "reduced-motion"]) {
        const page = new EventTarget();
        const surface = new EventTarget();
        surface.ownerDocument = page;
        let timers = 0;
        page.hidden = mode === "hidden";
        page.defaultView = {
            matchMedia: () => ({ matches: mode === "reduced-motion" }),
            setTimeout() { timers++; return 1; },
            clearTimeout() { timers--; },
        };
        const calls = [];
        const closing = finishVideoClose(surface, surface, () => calls.push("retire"), () => calls.push("closed"));
        if (mode === "hide-during-fade") {
            assert.deepEqual(calls, []);
            assert.equal(timers, 1);
            page.hidden = true;
            page.dispatchEvent(new Event("visibilitychange"));
        } else if (mode === "visible") {
            const opacity = () => Object.assign(new Event("transitionend"), { propertyName: "opacity" });
            assert.deepEqual(calls, []);
            surface.dispatchEvent(opacity());
            await new Promise(setImmediate);
            assert.deepEqual(calls, ["retire"]);
            assert.equal(timers, 1);
            surface.dispatchEvent(opacity());
        }
        await closing;
        assert.deepEqual(calls, ["retire", "closed"]);
        assert.equal(timers, 0);
    }
});

test("pause requested during probing is retained by native startup", async () => {
    const probe = deferred();
    const probing = deferred();
    const commands = [];
    const { player } = fixture({
        videoProxyRegister: async () => ({ id: "proxy", url: "http://127.0.0.1/video" }),
        videoProxyRelease: async () => {},
        doviProbe: () => { probing.resolve(); return probe.promise; },
        doviOpen: async () => ({ id: "native", url: "http://127.0.0.1/frame" }),
        doviClose: async () => {},
        doviCommand: async (id, command) => { commands.push([id, command.operation]); },
    });
    const opening = open(player);
    await probing.promise;
    await player.videoCommand({ sourceId: "mv", operation: "pause" });
    probe.resolve(true);
    await opening;
    assert.ok(commands.some(([id, operation]) => id === "native" && operation === "pause"));
    assert.ok(!commands.some(([, operation]) => operation === "play"));
    await player.closeVideo("mv");
});

test("overlapping loads release the old proxy before registering the next", async () => {
    const probe = deferred();
    const probing = deferred();
    const order = [];
    let count = 0;
    const { player, events } = fixture({
        videoProxyRegister: async () => {
            const id = `proxy-${++count}`;
            order.push(`register:${id}`);
            return { id, url: `http://127.0.0.1/${id}` };
        },
        videoProxyRelease: async (id) => { order.push(`release:${id}`); },
        doviProbe: () => {
            if (count === 1) { probing.resolve(); return probe.promise; }
            return Promise.resolve(false);
        },
    });
    const first = open(player);
    await probing.promise;
    const second = player.selectVideoSource({ sourceId: "mv", sourceKey: source.key });
    probe.resolve(false);
    await Promise.all([first, second]);
    assert.deepEqual(order, ["register:proxy-1", "release:proxy-1", "register:proxy-2"]);
    assert.ok(events.has("loadedmetadata"));
    await player.closeVideo("mv");
    assert.equal(order.at(-1), "release:proxy-2");
});

test("closing during registration releases its eventual proxy and installs no listeners", async () => {
    const registration = deferred();
    const registering = deferred();
    const released = [];
    const { player, events } = fixture({
        videoProxyRegister: () => { registering.resolve(); return registration.promise; },
        videoProxyRelease: async (id) => { released.push(id); },
    });
    const opening = open(player);
    await registering.promise;
    const closing = player.closeVideo("mv");
    registration.resolve({ id: "late", url: "http://127.0.0.1/late" });
    await Promise.all([opening, closing]);
    assert.deepEqual(released, ["late"]);
    assert.equal(events.size, 0);
});
