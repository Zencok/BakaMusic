const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { smoke, runtimeBinary } = require("./plugin-runtime-smoke.cjs");
const { prunePackagedRuntime } = require("./build-plugin-runtime.cjs");

async function main() {
    const root = path.resolve(__dirname, "..");
    const workspace = path.join(root, "plugin-runtime");
    const upstream = JSON.parse(fs.readFileSync(path.join(workspace, "UPSTREAM.json"), "utf8"));
    assert.equal(upstream.commit, "236e46302cfb4334bd964bde38991fbbeb339d07");
    for (const entry of upstream.importedFiles) {
        const actual = crypto.createHash("sha256").update(fs.readFileSync(path.join(workspace, entry.path))).digest("hex");
        assert.equal(actual, entry.sha256, `Vendored upstream source changed: ${entry.path}`);
    }
    const manifest = fs.readFileSync(path.join(workspace, "Cargo.toml"), "utf8");
    assert.doesNotMatch(manifest, /\.\.\/.*BakaMusicFlutter|[A-Za-z]:[\\/]/);
    assert.match(manifest, /rquickjs-sys = \{ path = "rust\/vendor\/rquickjs-sys" \}/);
    const webpack = fs.readFileSync(path.join(root, "config/webpack.main.config.ts"), "utf8");
    assert.doesNotMatch(webpack, /(?:^|\n)\s*(?:lx_)?plugin_host:/);
    const forge = fs.readFileSync(path.join(root, "forge.config.ts"), "utf8");
    assert.ok(forge.includes("native|plugin-runtime"), "Rust source must be excluded from ASAR");
    assert.match(forge, /afterCopyExtraResources/, "Target filtering must run before code signing");
    const fixture = fs.mkdtempSync(path.join(os.tmpdir(), "baka-runtime-package-"));
    try {
        for (const [platform, arch] of [["win32", "x64"], ["darwin", "x64"], ["darwin", "arm64"], ["mas", "arm64"], ["linux", "x64"]]) {
            const runtimePlatform = platform === "mas" ? "darwin" : platform;
            const staged = path.join(fixture, `${platform}-${arch}`);
            const stagedRoot = path.join(staged, runtimePlatform === "darwin" ? "BakaMusic.app/Contents/Resources" : "resources", "res/.service/plugin-v2");
            const target = `${runtimePlatform}-${arch}`;
            fs.mkdirSync(path.join(stagedRoot, target), { recursive: true });
            fs.mkdirSync(path.join(stagedRoot, "other-platform"), { recursive: true });
            fs.writeFileSync(path.join(stagedRoot, target, "runtime.json"), JSON.stringify({ platform: runtimePlatform, arch, runtime: "rust-quickjs-v2" }));
            fs.writeFileSync(path.join(stagedRoot, target, `baka-plugin-runtime${platform === "win32" ? ".exe" : ""}`), "fixture");
            await prunePackagedRuntime(staged, platform, arch);
            assert.deepEqual(fs.readdirSync(stagedRoot), [target]);
            await assert.rejects(prunePackagedRuntime(staged, platform, arch === "x64" ? "arm64" : "x64"));
            if (runtimePlatform === "darwin") {
                fs.mkdirSync(path.join(staged, "Other.app"));
                await assert.rejects(prunePackagedRuntime(staged, platform, arch), /Expected one staged/);
                assert.ok(fs.existsSync(path.join(stagedRoot, target)), "Ambiguous bundles must not be pruned");
            }
        }
        const emptyStaging = path.join(fixture, "empty");
        fs.mkdirSync(emptyStaging);
        await assert.rejects(prunePackagedRuntime(emptyStaging, "darwin", "x64"), /Expected one staged/);
    } finally { fs.rmSync(fixture, { recursive: true, force: true }); }
    const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
    for (const name of ["start", "dev", "package", "make", "publish"]) {
        assert.ok(pkg.scripts[name].includes("build:plugin-runtime"), `${name} must build the native runtime`);
    }
    let binary = runtimeBinary();
    if (process.argv.includes("--packaged")) {
        const app = path.join(root, "out", `BakaMusic-${process.platform}-${process.arch}`);
        const resources = process.platform === "darwin"
            ? path.join(app, "BakaMusic.app/Contents/Resources") : path.join(app, "resources");
        const runtimeRoot = path.join(resources, "res/.service/plugin-v2");
        assert.deepEqual(fs.readdirSync(runtimeRoot).filter((name) => fs.statSync(path.join(runtimeRoot, name)).isDirectory()),
            [`${process.platform}-${process.arch}`], "Package must contain only its own target runtime");
        binary = path.join(runtimeRoot, `${process.platform}-${process.arch}`, path.basename(binary));
        assert.ok(!fs.existsSync(path.join(resources, "app/plugin-runtime")));
        const asar = require("@electron/asar");
        assert.ok(!asar.listPackage(path.join(resources, "app.asar")).some((entry) => /(?:^|\/)plugin-runtime\//.test(entry)),
            "Cargo source/artifacts must not enter ASAR");
    }
    const runtimeRoot = path.dirname(binary);
    const runtime = JSON.parse(fs.readFileSync(path.join(runtimeRoot, "runtime.json"), "utf8"));
    assert.equal(runtime.runtime, "rust-quickjs-v2");
    assert.equal(runtime.protocolVersion, 2);
    assert.equal(runtime.platform, process.platform);
    assert.equal(runtime.arch, process.arch);
    for (const license of ["BakaMusicFlutter-SOURCE-AVAILABLE.txt", "LX-Walnut-Mobile-Apache-2.0.txt", "QuickJS-MIT.txt", "OpenCC-LICENSE.txt", "Temari-MIT.txt", "Apple-HLS-MIT.txt", "lyrics/LICENSE-AMLL", "lyrics/LICENSE-BakaMusic", "lyrics/LICENSE-xmldom"]) {
        assert.ok(fs.existsSync(path.join(runtimeRoot, "licenses", license)), `Missing distributed notice ${license}`);
    }
    await smoke(binary);
    console.log("plugin-runtime-packaging: standalone provenance, build wiring, notices and executable passed");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
