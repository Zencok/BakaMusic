// Run with node_modules/.bin/electron scripts/seek-playback-smoke.cjs [--verify-714] FILE ...
// Use continuous non-silent local audio. Measures Chromium before a muted gain,
// not physical device latency. Requires the release Rust runtime.
const { app, BrowserWindow } = require("electron");
const path = require("node:path");
const fs = require("node:fs");
require("ts-node/register/transpile-only");
const { AudioRuntimeClient } = require("../src/common/audio-runtime-client.ts");

async function measure(url, verify714) {
    const audio = new Audio();
    const context = new AudioContext();
    const input = context.createMediaElementSource(audio);
    const mute = context.createGain();
    mute.gain.value = 0;
    input.connect(mute).connect(context.destination);
    audio.crossOrigin = "anonymous";
    audio.src = url;
    const delay = () => new Promise(resolve => setTimeout(resolve, 5));
    async function until(check) {
        const deadline = performance.now() + 15000;
        while (!check()) {
            if (audio.error || performance.now() >= deadline) {
                throw Error("No playback progress, media error " + (audio.error?.code ?? "none"));
            }
            await delay();
        }
    }
    try {
        await context.resume();
        await audio.play();
        await until(() => audio.currentTime > 0);
        // Test fixtures for this mode must carry signal on every speaker.
        // Tap the media element before the output device can downmix it.
        if (verify714) {
            const splitter = context.createChannelSplitter(12);
            input.connect(splitter);
            const taps = Array.from({ length: 12 }, (_, index) => {
                const tap = context.createAnalyser();
                tap.fftSize = 256;
                splitter.connect(tap, index);
                return tap;
            });
            const samples = new Float32Array(256);
            await until(() => taps.every(tap => {
                tap.getFloatTimeDomainData(samples);
                return samples.some(sample => Math.abs(sample) > 0.0001);
            }));
            input.disconnect(splitter);
            splitter.disconnect();
        }
        const results = [];
        for (const ratio of [0.8, 0.8, 0.2, 0.9]) {
            const target = audio.duration * ratio;
            const start = performance.now();
            audio.currentTime = target;
            await until(() => !audio.seeking && Math.abs(audio.currentTime - target) < 0.5);
            const seeked = performance.now();
            // A new analyser cannot retain the previous request's samples.
            const tap = context.createAnalyser();
            tap.fftSize = 256;
            const data = new Float32Array(tap.fftSize);
            input.connect(tap);
            await until(() => {
                tap.getFloatTimeDomainData(data);
                return audio.currentTime > target && data.some(sample => Math.abs(sample) > 0.0001);
            });
            input.disconnect(tap);
            results.push({ target: Math.round(target), seekedMs: Math.round(seeked - start),
                signalMs: Math.round(performance.now() - start) });
        }
        return results;
    } finally {
        audio.pause();
        audio.removeAttribute("src");
        audio.load();
        await context.close();
    }
}

async function run() {
    const verify714 = process.argv.includes("--verify-714");
    const files = process.argv.slice(2).filter(arg => arg !== "--verify-714");
    if (!files.length) throw Error("Supply one or more non-silent local files");
    const root = path.resolve(__dirname, "..", "artifacts");
    const profile = path.join(root, "seek-smoke");
    fs.mkdirSync(profile, { recursive: true });
    app.setPath("userData", profile);
    await app.whenReady();
    const runtime = new AudioRuntimeClient(path.join(root, "rust/release",
        process.platform === "win32" ? "baka-plugin-runtime.exe" : "baka-plugin-runtime"));
    const window = new BrowserWindow({ show: false, webPreferences: {
        nodeIntegration: false, contextIsolation: true, sandbox: true, backgroundThrottling: false,
    } });
    try {
        await window.loadURL("about:blank");
        for (const file of files) {
            const start = performance.now();
            const source = await runtime.call("audio.open", { url: fs.realpathSync(file) }, 60000);
            const openMs = Math.round(performance.now() - start);
            try {
                if (verify714 && (source.channels !== 12 || source.channelMask !== 0x2d63f)) {
                    throw Error("Expected 7.1.4 PCM from the Rust decoder");
                }
                const readings = await window.webContents.executeJavaScript(
                    "(" + measure.toString() + ")(" + JSON.stringify(source.url) + "," + verify714 + ")", true);
                console.log(JSON.stringify({ codec: source.codec, channels: source.channels, seconds: source.duration, openMs, readings }));
            } finally {
                await runtime.call("audio.close", { token: source.token });
            }
        }
    } finally {
        runtime.dispose();
        window.destroy();
    }
}

const watchdog = setTimeout(() => app.exit(1), 180000);
run().then(() => app.exit(0), error => {
    console.error(error.message);
    app.exit(1);
}).finally(() => clearTimeout(watchdog));
