/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { prunePackagedRuntime } = require("./build-plugin-runtime.cjs");

const {
    createExternalRuntimePlugin,
} = require("../config/forge-external-runtime-plugin.ts");

async function main() {
    const projectRoot = path.join(__dirname, "..");
    // Exercise the actual staged-resource pruner, including a non-target
    // native prebuilt tree. Workspace generated assets must remain untouched.
    const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "baka-staging-"));
    try {
        const stagedRes = path.join(temporary, "resources", "res");
        const runtime = path.join(stagedRes, ".service", "plugin-v2", "win32-x64");
        fs.mkdirSync(runtime, { recursive: true });
        fs.writeFileSync(path.join(runtime, "runtime.json"), JSON.stringify({ platform: "win32", arch: "x64", runtime: "rust-quickjs-v2" }));
        fs.writeFileSync(path.join(runtime, "baka-plugin-runtime.exe"), "fixture");
        for (const directory of [".runtime/mpv/win32-x64", ".service/native", ".service/native/prebuilt/linux-x64", ".service/plugin-v2/darwin-arm64"]) {
            fs.mkdirSync(path.join(stagedRes, directory), { recursive: true });
        }
        for (const relative of [".runtime/mpv/win32-x64/libmpv-2.dll", ".service/native/transcode.node", ".service/native/prebuilt/linux-x64/transcode.node", ".service/native/taglib.node"]) {
            fs.writeFileSync(path.join(stagedRes, relative), "fixture");
        }
        await prunePackagedRuntime(temporary, "win32", "x64");
        assert.equal(fs.existsSync(path.join(stagedRes, ".runtime/mpv")), false);
        assert.equal(fs.existsSync(path.join(stagedRes, ".service/native/transcode.node")), false);
        assert.equal(fs.existsSync(path.join(stagedRes, ".service/native/prebuilt/linux-x64/transcode.node")), false);
        assert.equal(fs.existsSync(path.join(stagedRes, ".service/native/taglib.node")), false);
        assert.equal(fs.existsSync(path.join(runtime, "baka-plugin-runtime.exe")), true);
        assert.equal(fs.existsSync(path.join(stagedRes, ".service/plugin-v2/darwin-arm64")), false);
    } finally {
        assert.equal(path.dirname(temporary), os.tmpdir());
        fs.rmSync(temporary, { recursive: true, force: true });
    }
    const plugin = createExternalRuntimePlugin([
        "sharp",
        "get-windows",
        "koffi",
        "@particle/dbus-next",
    ]);
    plugin.init(projectRoot);

    const forgeConfig = await plugin.getHooks().resolveForgeConfig({});
    const ignore = forgeConfig.packagerConfig.ignore;
    assert.equal(typeof ignore, "function");

    assert.equal(ignore("/node_modules/sharp/package.json"), false);
    assert.equal(ignore("/node_modules/sharp/dist/index.cjs"), false);
    assert.equal(ignore("/node_modules/sharp/dist/index.mjs"), true);
    assert.equal(ignore("/node_modules/sharp/src/sharp.cc"), true);

    const sharpMetadata = JSON.parse(fs.readFileSync(
        path.join(projectRoot, "node_modules/sharp/package.json"),
        "utf8",
    ));
    const installedPlatformPackage = Object.keys(
        sharpMetadata.optionalDependencies,
    ).find((packageName) => fs.existsSync(
        path.join(projectRoot, "node_modules", packageName),
    ));
    assert.ok(installedPlatformPackage);
    assert.equal(
        ignore(`/node_modules/${installedPlatformPackage}/package.json`),
        false,
    );

    assert.equal(ignore("/node_modules/get-windows/lib/windows.js"), false);
    assert.equal(
        ignore("/node_modules/@mapbox/node-pre-gyp/lib/pre-binding.js"),
        false,
    );
    assert.equal(ignore("/node_modules/consola/index.js"), false);
    assert.equal(ignore("/node_modules/detect-libc/lib/detect-libc.js"), false);
    assert.equal(ignore("/node_modules/nopt/lib/nopt-lib.js"), false);
    assert.equal(ignore("/node_modules/semver/index.js"), false);
    assert.equal(ignore("/node_modules/koffi/index.cjs"), false);
    assert.equal(ignore("/node_modules/@particle/dbus-next/index.js"), false);
    assert.equal(ignore("/node_modules/event-stream/index.js"), false);
    assert.equal(ignore("/node_modules/xml2js/lib/parser.js"), false);


    for (const packageName of [
        "https-proxy-agent",
        "node-addon-api",
        "node-fetch",
        "node-gyp",
        "tar",
    ]) {
        assert.equal(ignore(`/node_modules/${packageName}`), true);
    }

    console.log("runtime packaging: all assertions passed");
}

main().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
