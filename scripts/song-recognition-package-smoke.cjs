const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { createHash } = require("node:crypto");

// The optional sibling supplies the actual distributed provider. Only its HTTP
// endpoint and unrelated detail/playback handlers are replaced for this UI test.
module.exports = async function prepareRecognitionSmoke(writePlugin, origin) {
    if (process.platform !== "win32") {
        return { handle: () => false, run: async () => ({ skipped: "System loopback capture is supported on Windows" }) };
    }
    const root = process.env.BAKA_PLUGINS_ROOT || path.resolve(__dirname, "../../baka-plugins");
    if (!fs.existsSync(path.join(root, "functions/v2-plugin.js"))) {
        return { handle: () => false, run: async () => ({ skipped: "Set BAKA_PLUGINS_ROOT for KG capture smoke" }) };
    }
    const generated = await require(path.join(root, "functions/v2-plugin.js")).handler({
        httpMethod: "GET", queryStringParameters: { plugin: "kg", source: "oi", key: "0".repeat(32) },
    });
    assert.equal(generated.statusCode, 200);
    const endpoint = "https://gateway.kugou.com/fingerprint.service/v1/music_trackid_mulit";
    assert.ok(generated.body.includes(endpoint), "Distributed KG must contain the real recognition implementation");
    const hash = "B".repeat(32);
    const code = generated.body.replaceAll(endpoint, `${origin}/recognition`) + `
handlers.entities.get = r => ({...r.entity, artwork:${JSON.stringify(`${origin}/pixel.png`)}, qualities:{"128k":{hash:${JSON.stringify(hash)},size:123456}}});
handlers.media.resolve = r => ({url:${JSON.stringify(`${origin}/native-video.wav`)},quality:r.quality});
`;
    const captures = [];
    let failure;
    return {
        handle(request, response) {
            if (!request.url?.startsWith("/recognition?")) return false;
            void (async () => {
                const chunks = [];
                for await (const chunk of request) chunks.push(chunk);
                const pcm = Buffer.concat(chunks);
                const params = new URL(request.url, origin).searchParams;
                const signature = params.get("signature");
                params.delete("signature");
                const sorted = [...params.keys()].sort().map(key => `${key}=${params.get(key)}`).join("");
                const salt = "OIlwieks28dk2k092lksi2UIkp";
                assert.equal(signature, createHash("md5").update(salt + sorted).update(pcm).update(salt).digest("hex"));
                assert.equal(request.headers["content-type"], "application/octet-stream");
                assert.ok(pcm.length >= 16_000 && pcm.length <= 176_000, `Unexpected 8kHz PCM length ${pcm.length}`);
                assert.equal(pcm.length % 2, 0);
                captures.push(pcm.length);
                response.writeHead(200, { "Content-Type": "application/json" });
                response.end(JSON.stringify({ status: 1, error_code: 0, data: [{ hash,
                    songname: "Recognition smoke track", singername: "Fixture", dist: 0.01,
                    timelength: 120000, album_audio_id: "12345",
                    union_cover: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAF/gL+AvzZAAAAAElFTkSuQmCC" }] }));
            })().catch(error => {
                failure = error;
                response.writeHead(500); response.end("Recognition smoke failed");
            });
            return true;
        },
        async run(session) {
            const filename = await writePlugin("cc.baka.kg", code);
            await session.evaluate(`window["@shared/plugin-manager"].installPluginFromLocal(${JSON.stringify(filename)}, {kind:"v2"})`, "install recognition provider after migration checks");
            await session.send("Page.bringToFront");
            await session.evaluate(`(() => {
                const button = [...document.querySelectorAll('.header-button')].find(node => /识曲|識曲|recognition/i.test(node.getAttribute('aria-label') || ''));
                if (!button) throw Error('Song recognition header action missing');
                button.click();
            })()`, "open song recognition");
            await session.waitForState('({open:!!document.querySelector(".song-recognition-mic")})', { open: true }, "recognition modal");
            // Trusted CDP gesture exercises Electron's real loopback permission
            // handler. No audio leaves the local fixture HTTP server.
            const click = await session.send("Runtime.evaluate", {
                expression: 'document.querySelector(".song-recognition-mic").click()', userGesture: true,
                awaitPromise: true, returnByValue: true,
            });
            assert.ok(!click.exceptionDetails);
            await session.waitForState(`(() => {
                const row = document.querySelector('.song-recognition-results li');
                const error = document.querySelector('.song-recognition-mic--failed');
                if (error) throw Error(document.querySelector('.song-recognition-status')?.textContent);
                return {found:!!row && row.textContent.includes('Recognition smoke track')};
            })()`, { found: true }, "real loopback PCM to V2 KG results");
            if (failure) throw failure;
            assert.equal(captures.length, 1);
            const screenshotDirectory = process.env.BAKAMUSIC_SMOKE_SCREENSHOT_DIR;
            if (screenshotDirectory) {
                fs.mkdirSync(screenshotDirectory, { recursive: true });
                const screenshot = await session.send("Page.captureScreenshot", { format: "png" });
                fs.writeFileSync(path.join(screenshotDirectory, "song-recognition.png"), Buffer.from(screenshot.data, "base64"));
            }
            await session.evaluate('document.querySelector(".song-recognition-actions button:nth-child(2)").click()', "favorite recognized track");
            await session.waitForState('({favorite:!!document.querySelector(".song-recognition-actions .is-favorite")})', { favorite: true }, "favorite recognized identity");
            await session.evaluate('document.querySelector(".song-recognition-actions button:first-child").click()', "play recognized track");
            await session.waitForState('({closed:!document.querySelector(".modal--song-recognition-container")})', { closed: true }, "recognized track playback");
            return { realLoopback: true, signedPcmBytes: captures[0], kgRecognition: true, favorite: true, playback: true };
        },
    };
};
