/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const path = require("node:path");
const {
    createDownloadPartPath,
    createDownloadResponsePlan,
    validateCompletedDownload,
    validateMediaFileSignature,
} = require("../src/webworkers/download-integrity");
const {
    getDownloadProgressPercent,
} = require("../src/renderer/core/downloader/progress");
const {
    LatestDownloadProgressBuffer,
    MAX_BUFFERED_DOWNLOAD_PROGRESS_TASKS,
} = require("../src/common/download-progress");

function headers(values) {
    const normalized = Object.fromEntries(
        Object.entries(values).map(([key, value]) => [key.toLowerCase(), String(value)]),
    );
    return {
        get(name) {
            return normalized[name.toLowerCase()] ?? null;
        },
    };
}

async function run() {
    assert.equal(getDownloadProgressPercent(null), 0);
    assert.equal(getDownloadProgressPercent({ downloaded: 50, total: 200 }), 25);
    assert.equal(getDownloadProgressPercent({ downloaded: -1, total: 200 }), 0);
    assert.equal(getDownloadProgressPercent({ downloaded: 250, total: 200 }), 100);

    const firstPart = createDownloadPartPath("C:/Music/song.mp3", "platform@track-1");
    const samePart = createDownloadPartPath("C:/Music/song.mp3", "platform@track-1");
    const secondPart = createDownloadPartPath("C:/Music/song.mp3", "platform@track-2");
    assert.equal(firstPart, samePart);
    assert.notEqual(firstPart, secondPart);
    assert.match(firstPart, /\.part$/);

    const resumed = createDownloadResponsePlan(206, headers({
        "content-type": "audio/mpeg",
        "content-length": "100",
        "content-range": "bytes 100-199/200",
    }), 100);
    assert.deepEqual(resumed, {
        append: true,
        startSize: 100,
        expectedBodySize: 100,
        totalSize: 200,
    });
    validateCompletedDownload(resumed, 100, 200);
    assert.throws(
        () => validateCompletedDownload(resumed, 99, 199),
        /Received 99 bytes/,
    );
    assert.throws(
        () => createDownloadResponsePlan(206, headers({
            "content-type": "audio/mpeg",
            "content-length": "100",
            "content-range": "bytes 99-198/200",
        }), 100),
        /expected 100/,
    );
    const restarted = createDownloadResponsePlan(200, headers({
        "content-type": "application/octet-stream",
        "content-length": "200",
    }), 100);
    assert.equal(restarted.append, false);
    assert.equal(restarted.startSize, 0);
    assert.throws(
        () => createDownloadResponsePlan(200, headers({
            "content-type": "text/html",
            "content-length": "20",
        }), 0),
        /Unexpected media type/,
    );

    validateMediaFileSignature(Buffer.from("49443304000000000000", "hex"), "song.mp3");
    validateMediaFileSignature(Buffer.from("664c614300000000", "hex"), "song.flac");
    validateMediaFileSignature(Buffer.from("4f67675300000000", "hex"), "song.ogg");
    validateMediaFileSignature(Buffer.from("00000018667479704d344120", "hex"), "song.m4a");
    assert.throws(
        () => validateMediaFileSignature(Buffer.from("3c68746d6c3e", "hex"), "song.mp3"),
        /Media signature/,
    );
    // FLAC body with wrong .mp3 path: detect + correct, do not only throw.
    {
        const {
            detectMediaExtension,
            resolveDownloadedFilePath,
        } = require("../src/webworkers/download-integrity");
        const flacBytes = Buffer.from("664c614300000000", "hex");
        assert.equal(detectMediaExtension(flacBytes), ".flac");
        const wrongPath = path.join("D:", "Downloads", "track.mp3");
        const fixedPath = path.join("D:", "Downloads", "track.flac");
        assert.deepEqual(
            resolveDownloadedFilePath(wrongPath, flacBytes),
            { filePath: fixedPath, detectedExt: ".flac" },
        );
        assert.throws(
            () => validateMediaFileSignature(flacBytes, "song.mp3"),
            /Media signature does not match \.mp3/,
        );
    }

    const backgroundProgress = new LatestDownloadProgressBuffer();
    for (let index = 0; index < 10_000; index++) {
        backgroundProgress.upsert({
            taskId: `task-${index % 5}`,
            downloaded: index,
        });
    }
    assert.equal(backgroundProgress.size, 5);
    const latestProgress = backgroundProgress.drain();
    assert.equal(latestProgress.length, 5);
    assert.equal(Math.max(...latestProgress.map((item) => item.downloaded)), 9_999);
    for (let index = 0; index < MAX_BUFFERED_DOWNLOAD_PROGRESS_TASKS + 10; index++) {
        backgroundProgress.upsert({ taskId: `unique-${index}`, downloaded: index });
    }
    assert.equal(backgroundProgress.size, MAX_BUFFERED_DOWNLOAD_PROGRESS_TASKS);
    console.log("download-integrity: all assertions passed");
}

run().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
