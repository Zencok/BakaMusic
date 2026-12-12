/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const {
    DOWNLOAD_MP3_BITRATES,
    classifyAudioCodec,
    isDownloadMp3Bitrate,
    isDownloadTranscodeMode,
    isTranscodableContainer,
    MAX_NATIVE_TRANSCODE_CONCURRENCY,
    normalizeAudioCodecName,
    resolveNativeTranscodeConcurrency,
    resolveNodeRuntimeWorkingSetLimitBytes,
    resolveTranscodeTarget,
} = require("../src/common/audio-transcode.ts");

function target(filePath, codecName, mode = "auto", mp3Bitrate = "320k") {
    return resolveTranscodeTarget({ filePath, codecName, mode, mp3Bitrate });
}

// --- container gate -------------------------------------------------------
for (const name of ["a.m4a", "A.M4A", "b.mp4", "c.m4b", "d.m4r"]) {
    assert.equal(isTranscodableContainer(name), true, `${name} should be a candidate`);
}
for (const name of ["a.mp3", "a.flac", "a.ogg", "a.wav", "a.ape", "noext", ".m4a", ""]) {
    assert.equal(isTranscodableContainer(name), false, `${name} must be left alone`);
}

// --- codec classification -------------------------------------------------
assert.equal(classifyAudioCodec("aac"), "lossy");
assert.equal(classifyAudioCodec("AAC"), "lossy");
assert.equal(classifyAudioCodec("  aac  "), "lossy");
assert.equal(classifyAudioCodec("opus"), "lossy");
assert.equal(classifyAudioCodec("flac"), "lossless");
assert.equal(classifyAudioCodec("alac"), "lossless");
assert.equal(classifyAudioCodec("pcm_s16le"), "lossless");
// Dolby / surround must never be downmixed.
for (const codec of ["ac4", "ac3", "eac3", "truehd", "dts", "dtshd"]) {
    assert.equal(classifyAudioCodec(codec), "preserve", `${codec} must be preserved`);
}
// Unknown codec is treated as untouchable rather than guessed at.
assert.equal(classifyAudioCodec(null), "preserve");
assert.equal(classifyAudioCodec(undefined), "preserve");
assert.equal(classifyAudioCodec(""), "preserve");
assert.equal(normalizeAudioCodecName(" FLAC "), "flac");

// --- target resolution ----------------------------------------------------
const aacTarget = target("song.m4a", "aac");
assert.equal(aacTarget.format, "mp3");
assert.equal(aacTarget.extension, ".mp3");
assert.equal(aacTarget.encoder, "shine");
assert.equal(aacTarget.lossless, false);

const flacTarget = target("song.m4a", "flac");
assert.equal(flacTarget.format, "flac");
assert.equal(flacTarget.extension, ".flac");
assert.equal(flacTarget.encoder, "flac");
assert.equal(flacTarget.encoderOptions, "");
assert.equal(flacTarget.lossless, true);

assert.equal(target("song.m4a", "alac").format, "flac");

// QQ 音乐 dolby ships AC-4 inside MP4 and must stay as downloaded.
assert.equal(target("dolby.mp4", "ac4"), null);
assert.equal(target("surround.m4a", "eac3"), null);

// Native containers are never re-encoded, whatever is inside them.
assert.equal(target("song.mp3", "mp3"), null);
assert.equal(target("song.flac", "flac"), null);

// Mode gate.
assert.equal(target("song.m4a", "aac", "off"), null);

// --- bitrate mapping ------------------------------------------------------
assert.equal(target("s.m4a", "aac", "auto", "192k").encoderOptions, "b=192k");
assert.equal(target("s.m4a", "aac", "auto", "256k").encoderOptions, "b=256k");
assert.equal(target("s.m4a", "aac", "auto", "320k").encoderOptions, "b=320k");
assert.equal(isDownloadMp3Bitrate("v0"), false, "unsupported VBR is not advertised");

// --- guards ---------------------------------------------------------------
assert.equal(isDownloadTranscodeMode("off"), true);
assert.equal(isDownloadTranscodeMode("auto"), true);
assert.equal(isDownloadTranscodeMode("mp3"), false);
assert.equal(isDownloadTranscodeMode(null), false);
for (const bitrate of DOWNLOAD_MP3_BITRATES) {
    assert.equal(isDownloadMp3Bitrate(bitrate), true);
}
assert.equal(isDownloadMp3Bitrate("128k"), false);
assert.equal(isDownloadMp3Bitrate(320), false);

// --- native batch sizing -------------------------------------------------
assert.equal(MAX_NATIVE_TRANSCODE_CONCURRENCY, 64);
assert.equal(resolveNativeTranscodeConcurrency(4, 8 * 1024 ** 3), 2);
assert.equal(resolveNativeTranscodeConcurrency(32, 64 * 1024 ** 3), 16);
assert.equal(resolveNativeTranscodeConcurrency(64, 64 * 1024 ** 3), 32);
assert.equal(resolveNativeTranscodeConcurrency(128, 128 * 1024 ** 3), 64);
assert.equal(resolveNativeTranscodeConcurrency(128, 4 * 1024 ** 3), 4);
assert.ok(resolveNodeRuntimeWorkingSetLimitBytes(32, 64 * 1024 ** 3) > 512 * 1024 ** 2);

require("./register-test-aliases.cjs");
const os = require("node:os");
const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "baka-rust-transcode-"));
const requests = [];
let respond = async () => {
    throw new Error("injected encoder failure");
};
class FakeAudioRuntimeClient {
    constructor(executable) {
        assert.equal(executable, "audio-runtime-fixture");
    }
    call(method, params) {
        requests.push({ method, params }); return respond(method, params);
    }
    dispose() {
        return undefined;
    }
}
const runtimeModule = require.resolve("../src/common/audio-runtime-client.ts");
require.cache[runtimeModule] = { id: runtimeModule, filename: runtimeModule, loaded: true, exports: { AudioRuntimeClient: FakeAudioRuntimeClient } };
process.env.BAKA_AUDIO_RUNTIME_PATH = "audio-runtime-fixture";
const { probeAudioCodecRust } = require("../src/common/transcode-native.ts");
const { transcodeDownloadedFile } = require("../src/webworkers/audio-transcode.ts");
const options = { mode: "auto", mp3Bitrate: "320k", deleteSource: true };
const input = path.join(temporary, "input.m4a");
const output = path.join(temporary, "input.mp3");
function resetInput() {
    fs.writeFileSync(input, "original download");
}
(async () => {
    resetInput();
    respond = async () => ({ codec: "aac" });
    assert.equal(await probeAudioCodecRust(input), "aac");
    assert.equal(requests.at(-1).method, "audio.probe");
    assert.equal(requests.at(-1).params.url, require("node:url").pathToFileURL(input).href);

    respond = async () => {
        throw new Error("encoder failed");
    };
    let result = await transcodeDownloadedFile(input, options);
    assert.equal(result.filePath, input);
    assert.equal(result.error, "encoder failed");
    assert.equal(fs.readFileSync(input, "utf8"), "original download");
    assert.equal(requests.at(-1).params.options.deleteSource, false, "Rust must not delete source before output validation");

    respond = async () => ({ filePath: output, transcoded: true, format: "mp3", codecName: "aac" });
    result = await transcodeDownloadedFile(input, options);
    assert.equal(result.transcoded, false, "missing output cannot replace original");
    assert.equal(fs.existsSync(input), true);
    fs.writeFileSync(output, "");
    result = await transcodeDownloadedFile(input, options);
    assert.match(result.error, /empty/);
    assert.equal(fs.existsSync(input), true);

    fs.writeFileSync(output, "encoded and published audio");
    result = await transcodeDownloadedFile(input, options);
    assert.equal(result.transcoded, true);
    assert.equal(result.filePath, output);
    assert.equal(fs.existsSync(input), false, "source deletion follows successful output validation");

    resetInput();
    result = await transcodeDownloadedFile(input, { ...options, deleteSource: false });
    assert.equal(result.transcoded, true);
    assert.equal(fs.existsSync(input), true);
    respond = async () => {
        fs.appendFileSync(input, " changed");
        return { filePath: output, transcoded: true, format: "mp3" };
    };
    result = await transcodeDownloadedFile(input, options);
    assert.match(result.error, /Source changed/);
    assert.equal(fs.existsSync(input), true, "changed input must never be deleted");

    respond = async () => ({ filePath: input, transcoded: false, codecName: "ac4" });
    result = await transcodeDownloadedFile(input, options);
    assert.equal(result.transcoded, false);
    assert.equal(result.codecName, "ac4");
    assert.equal(fs.existsSync(input), true, "Dolby/surround preservation stays lossless");
    const before = requests.length;
    await transcodeDownloadedFile(input, { ...options, mode: "off" });
    await transcodeDownloadedFile(output, options);
    assert.equal(requests.length, before, "disabled mode/native containers never start encoding");
    console.log("Rust download transcode policy and failure-safety tests passed");
})().catch((error) => {
    console.error(error); process.exitCode = 1;
}).finally(() => {
    assert.ok(path.resolve(temporary).startsWith(path.resolve(os.tmpdir()) + path.sep));
    fs.rmSync(temporary, { recursive: true, force: true });
});
