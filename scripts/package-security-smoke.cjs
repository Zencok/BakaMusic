const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const {
    FuseV1Options,
    getCurrentFuseWire,
} = require("@electron/fuses");
const { listPackage } = require("@electron/asar");

const root = path.resolve(__dirname, "..");
const platform = process.platform;
const arch = process.arch;
const bundleRoot = path.join(root, "out", `BakaMusic-${platform}-${arch}`);
const resourcesPath = platform === "darwin"
    ? path.join(bundleRoot, "BakaMusic.app", "Contents", "Resources")
    : path.join(bundleRoot, "resources");
const executablePath = platform === "darwin"
    ? path.join(bundleRoot, "BakaMusic.app", "Contents", "MacOS", "BakaMusic")
    : platform === "win32"
        ? path.join(bundleRoot, "BakaMusic.exe")
        : path.join(bundleRoot, "BakaMusic");

const enabled = 49;
const disabled = 48;

async function run() {
    assert.ok(fs.existsSync(executablePath), `packaged executable is missing: ${executablePath}`);
    assert.ok(
        fs.existsSync(path.join(resourcesPath, "app.asar")),
        "packaged application must use app.asar",
    );
    assert.equal(
        fs.existsSync(path.join(resourcesPath, "app")),
        false,
        "loose resources/app source tree must not be packaged",
    );
    const entries = listPackage(path.join(resourcesPath, "app.asar"))
        .map((entry) => entry.replaceAll("\\", "/"));
    assert.equal(entries.includes("/.webpack/main/native_video_render_worker.js"), false,
        "retired native video render worker must not be packaged");
    assert.equal(entries.includes("/.webpack/main/native_playback_host.js"), false,
        "retired native playback host must not be packaged");
    if (platform === "linux") {
        const asarEntries = new Set(listPackage(
            path.join(resourcesPath, "app.asar"),
        ).map((entry) => entry.replaceAll("\\", "/")));
        for (const entry of [
            "/node_modules/@particle/dbus-next/index.js",
            "/node_modules/event-stream/index.js",
            "/node_modules/xml2js/lib/parser.js",
        ]) {
            assert.ok(
                asarEntries.has(entry),
                `packaged Linux MPRIS dependency is missing: ${entry}`,
            );
        }
    }
    const mediaRuntimeRoot = path.join(
        resourcesPath,
        "res",
        ".runtime",
    );
    assert.equal(fs.existsSync(path.join(mediaRuntimeRoot, "mpv")), false, "retired libmpv runtime must not be packaged");
    const decoderPath = path.join(resourcesPath, "res", ".service", "plugin-v2", `${platform}-${arch}`,
        platform === "win32" ? "baka-plugin-runtime.exe" : "baka-plugin-runtime");
    assert.ok(fs.existsSync(decoderPath), "Rust decoder is missing");

    const transcodeAddon = path.join(
        resourcesPath,
        "res",
        ".service",
        "native",
        "transcode.node",
    );
    assert.equal(fs.existsSync(transcodeAddon), false, "retired libmpv transcode addon must not be packaged");

    assert.equal(fs.existsSync(path.join(resourcesPath, "res", ".service", "native")), false,
        "retired custom addon directory must not be packaged");

    if (platform === "win32" && arch === "x64") {
        const koffiAddon = path.join(
            resourcesPath,
            "app.asar.unpacked",
            "node_modules",
            "@koromix",
            "koffi-win32-x64",
            "win32_x64",
            "koffi.node",
        );
        assert.ok(fs.existsSync(koffiAddon), "packaged Koffi native addon is missing");
    }

    const fuses = await getCurrentFuseWire(executablePath);
    assert.equal(fuses[FuseV1Options.RunAsNode], disabled, "RunAsNode fuse must be disabled");
    assert.equal(
        fuses[FuseV1Options.EnableCookieEncryption],
        enabled,
        "cookie encryption fuse must be enabled",
    );
    assert.equal(
        fuses[FuseV1Options.EnableNodeOptionsEnvironmentVariable],
        disabled,
        "NODE_OPTIONS fuse must be disabled",
    );
    assert.equal(
        fuses[FuseV1Options.EnableNodeCliInspectArguments],
        disabled,
        "Node CLI inspect fuse must be disabled",
    );
    assert.equal(
        fuses[FuseV1Options.EnableEmbeddedAsarIntegrityValidation],
        enabled,
        "embedded ASAR integrity fuse must be enabled",
    );
    assert.equal(
        fuses[FuseV1Options.OnlyLoadAppFromAsar],
        enabled,
        "OnlyLoadAppFromAsar fuse must be enabled",
    );
    assert.equal(
        fuses[FuseV1Options.LoadBrowserProcessSpecificV8Snapshot],
        disabled,
        "browser-specific V8 snapshot fuse must be disabled",
    );
    assert.equal(
        fuses[FuseV1Options.GrantFileProtocolExtraPrivileges],
        enabled,
        "file protocol privilege fuse must support packaged renderer entries",
    );
    assert.equal(
        fuses[FuseV1Options.WasmTrapHandlers],
        enabled,
        "WebAssembly trap-handler fuse must be enabled",
    );

    console.log(`package-security-smoke: ASAR and Electron fuses verified (${platform}/${arch})`);
}

run().catch((error) => {
    console.error(error);
    process.exit(1);
});
