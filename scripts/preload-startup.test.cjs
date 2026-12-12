/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Node/Electron regression runner. */
const assert = require("node:assert/strict");
const path = require("node:path");

const root = path.resolve(__dirname, "..");
const output = path.join(root, "artifacts", "preload-startup");
const windows = ["main_window", "lrc_window", "minimode_window", "mv_window"];

async function build() {
    require("ts-node").register({ transpileOnly: true });
    const webpack = require("webpack");
    const DevServer = require("webpack-dev-server");
    const Generator = require("@electron-forge/plugin-webpack/dist/WebpackConfig").default;
    const forge = require("../forge.config.ts").default;
    const plugin = forge.plugins.find((candidate) => candidate.name === "webpack");
    const generator = new Generator(plugin.config, root, false, 0);
    const configs = await generator.getRendererConfig(plugin.config.renderer);
    const preloads = configs.filter((config) => config.output.filename === "[name]/preload.js");
    assert.ok(preloads.length > 0);
    for (const config of preloads) {
        config.output.path = output;
        config.plugins = config.plugins.filter((candidate) => candidate.constructor.name !== "ForkTsCheckerWebpackPlugin");
    }
    // Include a renderer compiler to verify it still receives the dev client.
    const renderer = configs.find((config) => config.output.filename !== "[name]/preload.js");
    renderer.entry = { renderer: path.join(root, "src/shared/local-media/common.ts") };
    renderer.output = { path: output, filename: "renderer.js" };
    renderer.plugins = plugin.config.renderer.config.plugins.filter((candidate) => candidate.constructor.name !== "ForkTsCheckerWebpackPlugin");
    const compiler = webpack([...preloads, renderer]);
    const compiled = new Promise((resolve, reject) => {
        compiler.hooks.done.tap("preload-startup-test", (stats) => {
            if (stats.hasErrors()) reject(new Error(stats.toString({ all: false, errors: true })));
            else resolve();
        });
        for (const child of compiler.compilers) {
            child.hooks.failed.tap("preload-startup-test", reject);
        }
    });
    const server = new DevServer({
        ...plugin.config.devServer,
        host: "127.0.0.1",
        port: 0,
        open: false,
        setupExitSignals: false,
        devMiddleware: { writeToDisk: true, stats: "errors-only" },
    }, compiler);
    try {
        await server.start();
        await compiled;
        const fs = require("node:fs");
        for (const name of windows) {
            const bundle = fs.readFileSync(path.join(output, name, "preload.js"), "utf8");
            assert.doesNotMatch(bundle, /webpack-dev-server\/client|webpack\/hot\/emitter|require\("events"\)/, name);
        }
        assert.match(fs.readFileSync(path.join(output, "renderer.js"), "utf8"), /webpack-dev-server\/client/);
    } finally {
        await server.stop();
        await new Promise((resolve, reject) => compiler.close((error) => error ? reject(error) : resolve()));
    }
    const { spawnSync } = require("node:child_process");
    const env = { ...process.env };
    delete env.ELECTRON_RUN_AS_NODE;
    const result = spawnSync(require("electron"), [__filename, "--electron"], {
        cwd: root, env, encoding: "utf8", timeout: 30_000, windowsHide: true,
    });
    assert.equal(result.status, 0, `${result.error ?? ""}\n${result.stdout}\n${result.stderr}`);
    console.log(result.stdout.trim());
}

async function run() {
    const { app, BrowserWindow, ipcMain } = require("electron");
    const deadline = setTimeout(() => app.exit(1), 20_000);
    app.setPath("userData", path.join(output, "user-data"));
    app.on("window-all-closed", () => undefined);
    ipcMain.handle("__ELECTRON_LOG__", () => ({}));
    ipcMain.on("shared/global-data/get-global-data", (event) => {
        event.returnValue = { appVersion: "test", platform: process.platform };
    });
    await app.whenReady();
    try {
        for (const name of windows) {
            const errors = [];
            const window = new BrowserWindow({ show: false, webPreferences: {
                preload: path.join(output, name, "preload.js"),
                sandbox: true, contextIsolation: true, nodeIntegration: false,
            } });
            window.webContents.on("preload-error", (_event, _file, error) => errors.push(error.message));
            try {
                await window.loadURL("data:text/html,<div></div>");
                assert.deepEqual(errors, [], name);
                assert.equal(await window.webContents.executeJavaScript(`
                    typeof window["@shared/utils"]?.appWindow?.setMainWindowFullScreen === "function"
                    && typeof window.require === "undefined"
                    ${name === "main_window" ? "&& typeof window[\"@shared/utils\"]?.fs?.readFile === \"function\"" : ""}
                `), true, name);
            } finally {
                window.destroy();
            }
        }
        console.log("Sandboxed development preload startup passed for all four windows");
    } finally {
        clearTimeout(deadline);
        app.quit();
    }
}

(process.argv.includes("--electron") ? run() : build()).catch((error) => {
    console.error(error);
    if (process.argv.includes("--electron")) require("electron").app.exit(1);
    else process.exitCode = 1;
});
