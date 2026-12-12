const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { client, runtimeBinary } = require("./plugin-runtime-smoke.cjs");

async function metadataSmoke(binary = runtimeBinary()) {
    const service = client(binary);
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "baka-metadata-rpc-"));
    try {
        const fixtures = path.resolve(__dirname, "../src/rust/src/metadata/fixtures");
        for (const extension of ["mp3", "flac", "m4a", "ogg", "opus"]) {
            const file = path.join(directory, `track.${extension}`);
            fs.copyFileSync(path.join(fixtures, `tone.${extension}`), file);
            const original = await service.call("metadata.read", { path: file, options: { skipCovers: true } });
            assert.ok(original.duration > 0, `${extension}: missing duration`);
            await service.call("metadata.write", { path: file,
                tags: { title: "RPC 曲目", artist: "BakaMusic", lyrics: "[00:00]Metadata smoke" } });
            const updated = await service.call("metadata.read", { path: file, options: { skipCovers: true } });
            assert.equal(updated.title, "RPC 曲目");
            assert.equal(updated.artist, "BakaMusic");
            assert.equal(updated.lyrics, "[00:00]Metadata smoke");
            assert.equal(updated.duration, original.duration, `${extension}: duration changed`);
            await service.call("metadata.write", { path: file, tags: { lyrics: null } });
            const cleared = await service.call("metadata.read", { path: file, options: { skipCovers: true } });
            assert.equal(cleared.title, "RPC 曲目");
            assert.ok(!cleared.lyrics);
        }
        const unsupported = path.join(directory, "track.wma");
        fs.copyFileSync(path.join(fixtures, "tone.wma"), unsupported);
        const bytes = fs.readFileSync(unsupported);
        await assert.rejects(service.call("metadata.write", { path: unsupported, tags: { title: "unchanged" } }), /unsupported/i);
        assert.deepEqual(fs.readFileSync(unsupported), bytes);
        for (const kind of ["qmc", "cenc"]) {
            await assert.rejects(service.call("encrypted_media.register", {
                kind, src: "http://127.0.0.1/private", key: "0".repeat(32),
            }), /private/i);
        }
        await service.call("encrypted_media.close", {});
        assert.ok(fs.readdirSync(directory).every((name) => name.startsWith("track.")), "temporary files leaked");
    } finally {
        await service.close();
        fs.rmSync(directory, { recursive: true, force: true });
    }
    console.log("Metadata runtime: actual RPC read/write/delete, unsupported-file preservation and private crypto target rejection passed");
}

module.exports = { metadataSmoke };
if (require.main === module) metadataSmoke().catch((error) => { console.error(error); process.exitCode = 1; });
