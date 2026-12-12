const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const test = require("node:test");
const ts = require("typescript");

function load(file, dependencies = {}, globals = {}) {
    const exports = {};
    vm.runInNewContext(ts.transpileModule(fs.readFileSync(path.join(__dirname, "..", file), "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText, { exports, require: (name) => {
        assert.ok(name in dependencies, `Unexpected dependency ${name}`);
        return dependencies[name];
    }, console, URL, ...globals });
    return exports;
}

test("renderer publishes metadata, finite timeline and complete commands, then retires handlers", async () => {
    const { installMediaSession } = load("src/shared/native-playback/media-session.ts", {
        "@shared/logger/renderer": { default: { logError: assert.fail } },
    }, {
        MediaMetadata: class { constructor(value) { Object.assign(this, value); } },
    });
    const handlers = new Map();
    const session = { setActionHandler: (name, handler) => handlers.set(name, handler),
        setPositionState(value) { this.position = value; } };
    let publish;
    const commands = [];
    let removed = false;
    const dispose = installMediaSession({ onMediaSession(callback) { publish = callback; return () => { removed = true; }; },
        mediaSessionReady: async () => {}, mediaSessionAction: async (id, event) => commands.push([id, event]),
    }, session);
    const value = { appMediaId: "music:1", title: "Track", artist: "Artist", album: "Album", artwork: "https://example.com/cover.png",
        state: "playing", position: 30, duration: 100, playbackRate: 1.5, nextEnabled: true, previousEnabled: true };
    publish(value);
    assert.equal(session.metadata.title, "Track");
    assert.equal(session.playbackState, "playing");
    assert.equal(session.position.position, 30);
    for (const action of ["play", "pause", "stop", "nexttrack", "previoustrack"]) handlers.get(action)({});
    handlers.get("seekto")({ seekTime: 200 });
    handlers.get("seekbackward")({ seekOffset: 50 });
    handlers.get("seekforward")({});
    assert.deepEqual(commands.map(([, event]) => event.action), ["play", "pause", "stop", "next", "previous", "seek", "seek", "seek"]);
    assert.deepEqual(commands.slice(-3).map(([, event]) => event.position), [100, 0, 40]);
    const metadata = session.metadata;
    publish({ ...value, position: 90, state: "paused" });
    assert.equal(session.metadata, metadata, "position updates preserve metadata object");
    publish({ ...value, duration: 0, nextEnabled: false, previousEnabled: false });
    assert.equal(session.position, undefined);
    assert.equal(handlers.get("nexttrack"), null);
    const stalePause = handlers.get("pause");
    const count = commands.length;
    publish({ ...value, appMediaId: "music:2" });
    stalePause({});
    assert.equal(commands.length, count, "retired track callbacks cannot control a replacement track");
    handlers.get("pause")({});
    assert.equal(commands.at(-1)[0], "music:2");
    publish(null);
    assert.equal(session.metadata, null);
    assert.equal(session.playbackState, "none");
    assert.ok([...handlers.values()].every((handler) => handler === null));
    dispose();
    assert.equal(removed, true);
});

test("main owns exactly one music/MV renderer, rejects inactive actions and restores music", () => {
    const controls = load("src/shared/native-playback/system-media-controls.ts", {
        "@/common/constant": { RepeatMode: { Queue: "queue", Loop: "loop", Shuffle: "shuffle" } },
        "@shared/logger/main": { default: { logError: (message, error) => { throw error ?? new Error(message); } } },
        "./mpris": { default: () => { throw new Error("Windows must not initialize MPRIS"); } },
    }, { process: { platform: "win32" } }).default;
    const window = (id) => ({ isDestroyed: () => false, webContents: { id, isDestroyed: () => false,
        send(channel, value) { this.last = value; } } });
    const music = window(1), video = window(2), actions = [];
    controls.attachWindow(music, (action) => actions.push(action));
    controls.attachVideoWindow(video);
    controls.setMusicItem({ platform: "local", id: 1, title: "Music", artist: "Artist" });
    controls.setPlaybackSnapshot({ sourceId: "audio-1", state: "paused", currentTime: 42, duration: 90, volume: 1, speed: 1 });
    assert.equal(music.webContents.last.title, "Music");
    assert.equal(video.webContents.last, null);
    controls.beginVideo({ title: "MV", artist: "Artist", album: "", artwork: "", appMediaId: "video-1" });
    assert.equal(music.webContents.last, null);
    assert.equal(video.webContents.last.title, "MV");
    controls.handleRendererAction(1, "local:1", { action: "play" });
    controls.handleRendererAction(2, "stale", { action: "play" });
    controls.handleRendererAction(2, "video-1", { action: "next" });
    controls.handleRendererAction(2, "video-1", { action: "seek", position: NaN });
    assert.equal(actions.length, 0);
    controls.handleRendererAction(2, "video-1", { action: "pause" });
    assert.equal(actions.length, 1);
    controls.endVideo();
    assert.equal(video.webContents.last, null);
    assert.equal(music.webContents.last.title, "Music");
    assert.equal(music.webContents.last.state, "paused");
    assert.equal(music.webContents.last.position, 42);
    controls.resetMedia();
    assert.equal(music.webContents.last, null);
});
