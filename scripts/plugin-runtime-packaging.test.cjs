/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console */
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { smoke, runtimeBinary } = require("./plugin-runtime-smoke.cjs");
const { prunePackagedRuntime } = require("./build-plugin-runtime.cjs");
const { metadataSmoke } = require("./metadata-runtime-smoke.cjs");

async function main() {
    const root = path.resolve(__dirname, "..");
    const workspace = path.join(root, "src", "rust");
    const upstream = JSON.parse(fs.readFileSync(path.join(workspace, "UPSTREAM.json"), "utf8"));
    for (const entry of upstream.importedFiles) {
        const actual = crypto.createHash("sha256").update(fs.readFileSync(path.join(workspace, entry.path))).digest("hex");
        assert.equal(actual, entry.sha256, `Vendored upstream source changed: ${entry.path}`);
    }
    for (const entry of upstream.adaptedFiles.filter((item) => item.sha256)) {
        assert.match(entry.sourceSha256, /^[a-f0-9]{64}$/);
        assert.ok(entry.sourcePath && entry.adaptation, "Adapted files retain their origin and reason");
        const actual = crypto.createHash("sha256").update(fs.readFileSync(path.join(workspace, entry.path))).digest("hex");
        assert.equal(actual, entry.sha256, `Adapted upstream source changed: ${entry.path}`);
    }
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
    } finally {
        fs.rmSync(fixture, { recursive: true, force: true });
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
        assert.ok(!fs.existsSync(path.join(resources, "app/src/rust")));
        const asar = require("@electron/asar");
        assert.ok(!asar.listPackage(path.join(resources, "app.asar")).some((entry) => /(?:^|\/)src\/rust(?:\/|$)/.test(entry.replaceAll("\\", "/"))),
            "Cargo source/artifacts must not enter ASAR");
    }
    const runtimeRoot = path.dirname(binary);
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(runtimeRoot, "UPSTREAM.json"), "utf8")), upstream,
        "Distributed provenance must match the current source layout");
    const runtime = JSON.parse(fs.readFileSync(path.join(runtimeRoot, "runtime.json"), "utf8"));
    assert.equal(runtime.runtime, "rust-quickjs-v2");
    assert.equal(runtime.protocolVersion, 2);
    assert.equal(runtime.platform, process.platform);
    assert.equal(runtime.arch, process.arch);
    for (const license of ["BakaMusicFlutter-SOURCE-AVAILABLE.txt", "LX-Walnut-Mobile-Apache-2.0.txt", "QuickJS-MIT.txt", "OpenCC-LICENSE.txt", "Apple-HLS-MIT.txt", "lyrics/LICENSE-AMLL", "lyrics/LICENSE-BakaMusic", "lyrics/LICENSE-xmldom", "audio/baka-ac4-core-0.2.3", "audio/baka-av3a-core-0.1.5", "audio/baka-av3a-container-0.1.5", "audio/lewton-0.10.2/LICENSE", "audio/ogg-0.8.0/LICENSE", "audio/baka-eac3", "audio/OpenJOC", "audio/ape-decoder-0.3.2/LICENSE-MIT", "audio/oxideav-wavpack-0.0.5/LICENSE", "audio/oxideav-core-0.1.43/LICENSE", "audio/shine-rs-0.1.6", "audio/flacenc-0.5.1", "video/baka-dovi-LICENSE.txt", "video/baka-dovi-NOTICE.txt"]) {
        assert.ok(fs.existsSync(path.join(runtimeRoot, "licenses", license)), `Missing distributed notice ${license}`);
    }
    await smoke(binary);
    await metadataSmoke(binary);
    console.log("plugin-runtime-packaging: standalone provenance, staged target filtering, notices and executable passed");
}
main().catch((error) => {
    console.error(error); process.exitCode = 1;
});
