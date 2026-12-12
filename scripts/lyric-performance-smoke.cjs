const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const root = path.resolve(__dirname, "..");
const label = process.argv.includes("--label") ? process.argv[process.argv.indexOf("--label") + 1] : "current";
assert.match(label, /^[a-z0-9-]+$/);
const output = path.join(root, "artifacts", "lyric-performance", label);

async function build() {
    require("ts-node").register({ transpileOnly: true, compilerOptions: { module: "commonjs", moduleResolution: "node10" } });
    const webpack = require("webpack");
    const { rendererConfig } = require("../config/webpack.renderer.config.ts");
    fs.mkdirSync(output, { recursive: true });
    fs.writeFileSync(path.join(output, "entry.tsx"), `
import React from "react";
import {createRoot} from "react-dom/client";
import {flushSync} from "react-dom";
import Player from "@renderer/components/AppleMusicLyricPlayer";
import {DomLyricPlayer} from "@amll-core/lyric-player/dom/index";
import "@amll-core/styles/index.css";
import "@renderer/components/MusicDetail/widgets/Lyric/index.scss";
const players=new Set();let updates=0;
const setLines=DomLyricPlayer.prototype.setLyricLines;
DomLyricPlayer.prototype.setLyricLines=function(...args){players.add(this);return setLines.apply(this,args)};
const dispose=DomLyricPlayer.prototype.dispose;
DomLyricPlayer.prototype.dispose=function(...args){players.delete(this);return dispose.apply(this,args)};
const update=DomLyricPlayer.prototype.update;
DomLyricPlayer.prototype.update=function(...args){updates++;return update.apply(this,args)};
const lines=Array.from({length:100},(_,i)=>({startTime:i*4000,endTime:(i+1)*4000,words:[{word:'Singing ',startTime:i*4000,endTime:i*4000+1200},{word:'together',startTime:i*4000+1200,endTime:(i+1)*4000}],isBG:i%9===8,isDuet:i%4===3,translatedLyric:'A translation of the lyric',romanLyric:''}));
const app=createRoot(document.getElementById('root'));
let state={active:true,playing:false,currentTimeMs:1600};
window.bench={render(patch){state={...state,...patch};flushSync(()=>app.render(<Player {...state} lyricLines={lines} markLinePlayState/>));},inspect(){return {players:players.size,animations:document.getAnimations().length,updates,nodes:document.querySelectorAll('*').length,visibility:document.visibilityState,dpr:devicePixelRatio,width:innerWidth,height:innerHeight,canvases:document.querySelectorAll('canvas').length}},unmount(){flushSync(()=>app.unmount())}};
window.bench.render({});window.ready=true;
`);
    fs.writeFileSync(path.join(output, "index.html"), '<!doctype html><html><head><meta charset="utf-8"><style>body{margin:0;background:#293243;color:white}#root{width:600px;height:620px;font-size:30px}</style></head><body><div id="root"></div><script src="bundle.js"></script></body></html>');
    await new Promise((resolve, reject) => {
        const compiler = webpack({ mode: "production", target: "web", entry: path.join(output, "entry.tsx"),
            output: { path: output, filename: "bundle.js", publicPath: "./" }, devtool: false,
            optimization: { minimize: false }, resolve: rendererConfig.resolve, module: { rules: rendererConfig.module.rules.map((rule) =>
                rule.use?.loader === "ts-loader" ? { ...rule, use: { ...rule.use, options: { ...rule.use.options,
                    compilerOptions: { ...rule.use.options.compilerOptions, rootDir: root } } } } : rule) },
            plugins: [new webpack.DefinePlugin({ "import.meta.env.DEV": "false" })] });
        compiler.run((error, stats) => compiler.close(() => error || stats.hasErrors()
            ? reject(error ?? new Error(stats.toString({ all: false, errors: true }))) : resolve()));
    });
}

async function measure() {
    const { app, BrowserWindow } = require("electron");
    const delay = (time) => new Promise((resolve) => setTimeout(resolve, time));
    app.setPath("userData", path.join(output, "user-data"));
    await app.whenReady();
    const window = new BrowserWindow({ width: 800, height: 700, show: false, webPreferences: {
        nodeIntegration: false, contextIsolation: true, sandbox: true, backgroundThrottling: true,
    } });
    const errors = [];
    window.webContents.on("console-message", (event) => {
        if (event.level === "error") { errors.push(event.message); console.error(event.message, event.lineNumber, event.sourceId); }
    });
    let layers = [];
    window.webContents.debugger.attach("1.3");
    window.webContents.debugger.on("message", (_event, method, params) => {
        if (method === "LayerTree.layerTreeDidChange") layers = params.layers ?? [];
    });
    const evaluate = (expression) => window.webContents.executeJavaScript(expression);
    try {
        await window.loadFile(path.join(output, "index.html"));
        window.showInactive();
        await window.webContents.debugger.sendCommand("LayerTree.enable");
        await window.webContents.debugger.sendCommand("Performance.enable");
        await delay(300);
        const capture = async () => ({ ...await evaluate("window.bench.inspect()"), layers: layers.length,
            layerPixels: layers.reduce((sum, layer) => sum + layer.width * layer.height, 0) });
        const initial = await capture();
        const image = await window.webContents.capturePage();
        const metadata = await require("sharp")(image.toPNG()).metadata();
        const raster = { width: metadata.width, height: metadata.height };
        assert.ok(Math.abs(raster.width - initial.width * initial.dpr) <= 1, "physical screenshot width must match viewport and DPR");
        assert.ok(Math.abs(raster.height - initial.height * initial.dpr) <= 1, "physical screenshot height must match viewport and DPR");
        await evaluate("window.bench.render({playing:true,currentTimeMs:1600})");
        await delay(1200);
        await evaluate("window.bench.render({playing:false,currentTimeMs:1600})");
        await delay(100);
        const paused = await capture();
        for (let i = 1; i <= 30; i++) {
            await evaluate(`window.bench.render({currentTimeMs:${i * 12000}})`);
            await delay(10);
        }
        const traversed = await capture();
        await evaluate("window.bench.render({active:false})");
        await delay(150);
        const hidden = await capture();
        await evaluate("window.bench.render({active:true,currentTimeMs:1600})");
        await delay(150);
        const restored = await capture();
        window.hide(); await delay(150);
        const windowHidden = await capture();
        window.showInactive(); await delay(150);
        const windowRestored = await capture();
        await evaluate("window.bench.unmount()"); await delay(50);
        const disposed = await capture();
        const resizeWarnings = errors.filter((message) => message.startsWith("ResizeObserver loop"));
        assert.deepEqual(errors.filter((message) => !message.startsWith("ResizeObserver loop")), []);
        assert.equal(disposed.players, 0);
        if (label !== "baseline") {
            assert.equal(hidden.players, 0, "offstage lyrics must release the player");
            assert.equal(hidden.animations, 0, "offstage lyrics must release animations");
            assert.equal(windowHidden.visibility, "hidden");
            assert.equal(windowHidden.players, 0, "native window hide must release lyrics");
            assert.equal(windowHidden.animations, 0);
            assert.equal(windowRestored.players, 1);
            assert.ok(windowRestored.animations > 0);
        }
        const report = { label, raster, initial, paused, traversed, hidden, restored, windowHidden, windowRestored, disposed, resizeWarnings: resizeWarnings.length };
        fs.writeFileSync(path.join(output, "result.json"), JSON.stringify(report, null, 2));
        console.log(JSON.stringify(report, null, 2));
    } finally { window.destroy(); app.quit(); }
}

if (process.argv.includes("--electron-child")) {
    const watchdog = setTimeout(() => require("electron").app.exit(1), 45_000);
    measure().catch((error) => { console.error(error); require("electron").app.exit(1); }).finally(() => clearTimeout(watchdog));
} else {
    (async () => {
        if (!process.argv.includes("--skip-build")) await build();
        const { spawn } = require("node:child_process");
        const child = spawn(require("electron"), [__filename, "--electron-child", "--label", label], { stdio: "inherit", windowsHide: true });
        process.exitCode = await new Promise((resolve) => child.once("exit", (code) => resolve(code ?? 1)));
    })().catch((error) => { console.error(error); process.exitCode = 1; });
}
