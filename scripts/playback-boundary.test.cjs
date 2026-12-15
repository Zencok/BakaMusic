/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const {
    LOCAL_MEDIA_PROTOCOL,
    createLocalMediaUrl,
    parseLocalMediaUrl,
    resolveLocalMediaByteRange,
} = require("../src/shared/local-media/common.ts");
const mediaConstants = require("../src/common/constant.ts");
const { supportLocalMediaType, recognizedDownloadMediaExtensions } = mediaConstants;
const { requiresRustAudio } = require("../src/common/rust-audio-policy.ts");
const Module = require("node:module");
const originalLoad = Module._load;
let resolveDownloadExtension;
try {
    Module._load = function (request, parent, isMain) {
        if (request === "@/common/constant") return mediaConstants;
        return originalLoad.call(this, request, parent, isMain);
    };
    ({ resolveDownloadExtension } = require("../src/common/download-extension.ts"));
} finally {
    Module._load = originalLoad;
}
const { autoDecryptLyric } = require(
    "../src/shared/plugin-manager/main/lyric-decrypt.ts",
);
const pako = require("pako");
const {
    getManagedMediaProxyServiceName,
    resolveManagedMediaProxyUrl,
    ServiceName,
} = require("../src/shared/service-manager/common.ts");

function testLocalMediaUrlContract() {
    const paths = [
        "C:\\Music\\Baka 音乐\\song.flac",
        "/home/music/Baka Music/song.ogg",
    ];
    for (const filePath of paths) {
        const mediaUrl = createLocalMediaUrl(filePath);
        assert.equal(new URL(mediaUrl).protocol, `${LOCAL_MEDIA_PROTOCOL}:`);
        assert.equal(parseLocalMediaUrl(mediaUrl), filePath);
    }

    assert.throws(
        () => parseLocalMediaUrl(`${LOCAL_MEDIA_PROTOCOL}://other/?path=test.mp3`),
        /invalid/,
    );
    assert.throws(
        () => parseLocalMediaUrl(
            `${LOCAL_MEDIA_PROTOCOL}://local/?path=a.mp3&path=b.mp3`,
        ),
        /invalid/,
    );
    assert.throws(
        () => parseLocalMediaUrl(
            `${LOCAL_MEDIA_PROTOCOL}://local/?path=a.mp3&extra=1`,
        ),
        /invalid/,
    );
}

function testLocalMediaRanges() {
    assert.equal(resolveLocalMediaByteRange(null, 100), null);
    assert.deepEqual(resolveLocalMediaByteRange("bytes=0-9", 100), {
        start: 0,
        end: 9,
    });
    assert.deepEqual(resolveLocalMediaByteRange("bytes=90-", 100), {
        start: 90,
        end: 99,
    });
    assert.deepEqual(resolveLocalMediaByteRange("bytes=-10", 100), {
        start: 90,
        end: 99,
    });
    assert.deepEqual(resolveLocalMediaByteRange("bytes=95-999", 100), {
        start: 95,
        end: 99,
    });
    for (const value of [
        "bytes=",
        "bytes=100-101",
        "bytes=20-10",
        "bytes=0-1,4-5",
        "items=0-1",
    ]) {
        assert.throws(
            () => resolveLocalMediaByteRange(value, 100),
            RangeError,
            value,
        );
    }
}

function testLocalFormatCoverage() {
    assert.equal(new Set(supportLocalMediaType).size, supportLocalMediaType.length);
    assert.equal(
        new Set(recognizedDownloadMediaExtensions).size,
        recognizedDownloadMediaExtensions.length,
    );
    for (const extension of [
        ".aac", ".adts", ".ac3", ".eac3", ".ec3", ".ac4", ".av3a",
        ".aif", ".aifc", ".aiff", ".alac", ".ape", ".caf", ".dff", ".dsf", ".flac",
        ".mp1", ".mp2", ".mp3", ".mpa", ".m4a", ".m4b", ".m4r", ".mp4",
        ".mka", ".mkv", ".mov", ".ogg", ".oga", ".opus", ".wav", ".wave",
        ".weba", ".webm", ".wv",
    ]) {
        assert.ok(supportLocalMediaType.includes(extension), extension);
        assert.ok(recognizedDownloadMediaExtensions.includes(extension), extension);
    }
    for (const extension of [
        ".wma", ".tak", ".tta", ".dts", ".dtshd", ".xm",
        ".mod", ".it", ".s3m", ".669", ".rf64", ".ts", ".m2ts", ".mts",
        ".3gp", ".amr", ".mlp", ".truehd", ".shn", ".mpc",
    ]) {
        assert.ok(!supportLocalMediaType.includes(extension), extension);
        assert.ok(recognizedDownloadMediaExtensions.includes(extension), extension);
    }
}

function testDownloadFormatPreservation() {
    for (const extension of ["ape", "wv"]) {
        assert.equal(requiresRustAudio({ url: `https://example.test/track.${extension.toUpperCase()}?token=1` }), true);
    }
    for (const codec of ["APE", "Monkey's Audio", "WavPack", "wv"]) {
        assert.equal(requiresRustAudio({ url: "https://example.test/noext", audioInfo: { codec } }), true);
    }
    assert.equal(requiresRustAudio({ audioInfo: { codec: "Vorbis", channels: 16 } }), true);
    assert.equal(requiresRustAudio({ audioInfo: { codec: "ogg-vorbis", channels: 16 } }), true);
    assert.equal(requiresRustAudio({ audioInfo: { codec: "vorbis", channels: 2 } }), false);
    assert.equal(requiresRustAudio({ url: "https://example.test/music.ogg" }), false);
    assert.equal(requiresRustAudio({ url: "https://example.test/track.wma" }), false);
    for (const extension of ["ape", "wma", "wv", "dts", "av3a"]) {
        for (const quality of ["320k", "flac"]) {
            assert.equal(
                resolveDownloadExtension(
                    `https://example.com/music.${extension.toUpperCase()}?token=1`,
                    quality,
                ),
                extension,
            );
        }
    }
    assert.equal(resolveDownloadExtension("https://example.com/music", "320k"), "mp3");
    assert.equal(resolveDownloadExtension("https://example.com/music", "flac"), "flac");
    assert.equal(resolveDownloadExtension("https://example.com/music.mgg", "flac"), "ogg");
    assert.equal(resolveDownloadExtension("https://example.com/music.mmp4", "flac"), "mp4");
    assert.equal(resolveDownloadExtension("https://example.com/music.mflac0", "320k"), "flac");
    assert.equal(
        resolveDownloadExtension("https://example.com/music.flac", "flac", { hasCencCek: true }),
        "m4a",
    );
}

function testLyricDecryptionCompatibility() {
    const syntheticQrc = "0C8D67DD3E549974B64ED2680459F13881AA15D10DB4CC8"
        + "324B86311D0D741BD6AF5D8724F2B7571B2B2BF976BE395E454A23CCB367E4"
        + "64B1DDFE92F44E29E20B5B9888F05C4C7375AC4DF56E28BDD11D00B7DF26D"
        + "990E9DBFB633EE400E1AB9387CEE7E713A899BDC25C77C4C74C6CC";
    assert.equal(
        autoDecryptLyric(syntheticQrc),
        "[0,1000]测(0,500)试(500,500)",
    );

    const compressed = pako.deflate("KRC 文本");
    assert.equal(new TextDecoder().decode(pako.inflate(compressed)), "KRC 文本");
    assert.ok(pako.inflate(compressed) instanceof Uint8Array);
}

function testManagedMediaProxyRouting() {
    const token = "d300e9c5c4a5e53b2289a0c4f9cce2b6";
    const hosts = {
        [ServiceName.MflacProxy]: "http://127.0.0.1:21868",
        [ServiceName.LunaProxy]: "http://127.0.0.1:21869",
    };
    const mflacUrl = `${hosts[ServiceName.MflacProxy]}/m/${token}.mp4`;
    const lunaUrl = `${hosts[ServiceName.LunaProxy]}/l/${token}.m4a`;
    assert.equal(
        getManagedMediaProxyServiceName(mflacUrl),
        ServiceName.MflacProxy,
    );
    assert.equal(
        getManagedMediaProxyServiceName(lunaUrl),
        ServiceName.LunaProxy,
    );
    assert.equal(resolveManagedMediaProxyUrl(mflacUrl, hosts), mflacUrl);
    assert.equal(
        resolveManagedMediaProxyUrl(
            `http://127.0.0.1:21870/m/${token}.mp4`,
            hosts,
        ),
        null,
    );
    for (const invalidUrl of [
        `http://localhost:21868/m/${token}.mp4`,
        `http://127.0.0.1:21868/m/${token}.mp4?redirect=1`,
        `http://127.0.0.1:21868/other/${token}.mp4`,
    ]) {
        assert.equal(getManagedMediaProxyServiceName(invalidUrl), null);
    }
}

function testTrackIdentityCompatibility() {
    const { createIndexMap } = require("../src/common/index-map.ts");
    const numeric = { platform: "org.example.music", id: 42 };
    const textual = { platform: "org.example.music", id: "42" };
    const typedIndex = createIndexMap([numeric, textual]);
    assert.equal(typedIndex.indexOf(numeric), 0);
    assert.equal(typedIndex.indexOf(textual), 1);
    const oldIndex = createIndexMap([{ platform: "Old platform", id: 42 }]);
    assert.equal(oldIndex.indexOf({ platform: "Old platform", id: "42" }), 0);
}

testLocalMediaUrlContract();
testLocalMediaRanges();
testLocalFormatCoverage();
testDownloadFormatPreservation();
testLyricDecryptionCompatibility();
testManagedMediaProxyRouting();
testTrackIdentityCompatibility();

console.log("playback-boundary: all assertions passed");
