import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { bumpBuildVersion, nextBuildVersion } from "./build-version.mjs";

const files = ["package.json", "package-lock.json", "Cargo.toml", "Cargo.lock", "src-tauri/tauri.conf.json", "src/tauri-bridge/install.ts"];
const sourceRoot = new URL("../", import.meta.url);

function fixture(t) {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "baka-build-version-"));
    t.after(() => fs.rmSync(root, { recursive: true, force: true }));
    for (const file of files) {
        const destination = path.join(root, file);
        fs.mkdirSync(path.dirname(destination), { recursive: true });
        fs.copyFileSync(new URL(file, sourceRoot), destination);
    }
    return root;
}

test("alpha/beta/rc builds advance their counter; stable builds advance patch", () => {
    assert.equal(nextBuildVersion("2.0.0-alpha.3"), "2.0.0-alpha.4");
    assert.equal(nextBuildVersion("2.0.0-alpha.9"), "2.0.0-alpha.10");
    assert.equal(nextBuildVersion("2.0.0-beta.9"), "2.0.0-beta.10");
    assert.equal(nextBuildVersion("2.0.0-rc"), "2.0.0-rc.1");
    assert.equal(nextBuildVersion("2.0.9"), "2.0.10");
    assert.throws(() => nextBuildVersion("invalid"));
});

test("two consecutive builds synchronize every app version and preserve third party packages", t => {
    const root = fixture(t);
    const read = file => fs.readFileSync(path.join(root, file), "utf8");
    const initial = JSON.parse(read("package.json")).version;
    const registryFixture = `\n[[package]]\nname = "baka-test-registry"\nversion = "${initial}"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n`;
    fs.appendFileSync(path.join(root, "Cargo.lock"), registryFixture);
    const originalPackages = JSON.parse(read("package-lock.json")).packages;
    for (const expected of [nextBuildVersion(initial), nextBuildVersion(nextBuildVersion(initial))]) {
        assert.equal(bumpBuildVersion(root), expected);
        assert.equal(JSON.parse(read("package.json")).version, expected);
        const lock = JSON.parse(read("package-lock.json"));
        assert.equal(lock.version, expected);
        assert.equal(lock.packages[""].version, expected);
        for (const [key, value] of Object.entries(originalPackages)) {
            if (key) assert.deepEqual(lock.packages[key], value);
        }
        assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, expected);
        assert.ok(read("Cargo.toml").includes(`version = "${expected}"`));
        assert.ok(read("src/tauri-bridge/install.ts").includes(`appVersion: "${expected}"`));
        const workspaceBlocks = read("Cargo.lock").split("[[package]]").filter(block => /^name = "baka-/m.test(block) && !/^source = /m.test(block));
        assert.ok(workspaceBlocks.length >= 15);
        for (const block of workspaceBlocks) assert.ok(block.includes(`version = "${expected}"`));
        assert.ok(read("Cargo.lock").endsWith(registryFixture));
    }
});

test("a mismatched input fails before any version source is written", t => {
    const root = fixture(t);
    fs.writeFileSync(path.join(root, "src-tauri/tauri.conf.json"), '{"version":"0.0.0"}\n');
    const before = files.map(file => fs.readFileSync(path.join(root, file), "utf8"));
    assert.throws(() => bumpBuildVersion(root), /Version mismatch/);
    assert.deepEqual(files.map(file => fs.readFileSync(path.join(root, file), "utf8")), before);
});
