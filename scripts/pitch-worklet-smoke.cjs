// Run with node_modules/.bin/electron scripts/pitch-worklet-smoke.cjs
// No speakers required. Exercise Chromium's actual multichannel render graph.
const { app, BrowserWindow } = require("electron");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");

async function render(moduleUrl) {
    const rate = 48000;
    const frames = rate / 2;
    const results = [];
    for (const [width, outputs, pitch] of [[12, 12, 12], [8, 8, -12], [6, 6, 0], [12, 2, 12]]) {
        const context = new OfflineAudioContext(outputs, frames, rate);
        await context.audioWorklet.addModule(moduleUrl);
        const node = new AudioWorkletNode(context, "bakamusic-pitch-shifter", {
            outputChannelCount: [outputs], channelCountMode: "max", channelInterpretation: "discrete",
        });
        node.parameters.get("semitones").value = pitch;
        const source = context.createBufferSource();
        const buffer = context.createBuffer(width, frames, rate);
        for (let ch = 0; ch < width; ch++) {
            if (outputs === 2 && ch !== 2) continue;
            const samples = buffer.getChannelData(ch);
            for (let i = 0; i < frames; i++) samples[i] = 0.2 * Math.sin(2 * Math.PI * (400 + 50 * ch) * i / rate);
        }
        source.buffer = buffer;
        source.connect(node).connect(context.destination);
        source.start();
        const rendered = await context.startRendering();
        for (let ch = 0; ch < outputs; ch++) {
            const data = rendered.getChannelData(ch);
            const hz = (400 + 50 * (outputs === 2 ? 2 : ch)) * 2 ** (pitch / 12);
            let real = 0, imag = 0;
            for (let i = frames / 2; i < frames; i++) {
                const phase = 2 * Math.PI * hz * i / rate;
                real += data[i] * Math.cos(phase);
                imag += data[i] * Math.sin(phase);
            }
            if (!(Math.hypot(real, imag) > 100)) throw Error("Missing " + hz + " Hz on channel " + ch);
        }
        results.push({ width, outputs, pitch });
    }
    return results;
}

async function run() {
    const profile = path.resolve(__dirname, "../artifacts/pitch-smoke");
    fs.mkdirSync(profile, { recursive: true });
    app.setPath("userData", profile);
    await app.whenReady();
    const window = new BrowserWindow({ show: false, webPreferences: { sandbox: true, contextIsolation: true } });
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "pitch-smoke-"));
    try {
        fs.writeFileSync(path.join(folder, "index.html"), "<!doctype html><title>Pitch test</title>");
        fs.copyFileSync(path.resolve(__dirname, "../src/renderer/core/track-player/controller/pitch-shifter.worklet.js"),
            path.join(folder, "worklet.js"));
        await window.loadFile(path.join(folder, "index.html"));
        console.log(await window.webContents.executeJavaScript("(" + render.toString() + ")('./worklet.js')"));
    } finally {
        window.destroy();
        fs.rmSync(folder, { recursive: true, force: true });
    }
}
setTimeout(() => app.exit(1), 30000);
run().then(() => app.exit(0), error => { console.error(error); app.exit(1); });
