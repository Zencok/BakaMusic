// Offline peer for the native session protocol. All keys are synthetic fixtures.
const assert = require("node:assert/strict");
const crypto = require("node:crypto");

const privateKey = crypto.createPrivateKey({
    key: Buffer.concat([Buffer.from("302e020100300506032b656e04220420", "hex"), Buffer.alloc(32, 0x42)]),
    format: "der", type: "pkcs8",
});
const serverPublicKey = crypto.createPublicKey(privateKey).export({ format: "der", type: "spki" }).subarray(-32);
const proofSecret = Buffer.alloc(32, 0x77);
const sessionKey = Buffer.alloc(32, 0x99);
const derive = (key, salt, info) => Buffer.from(crypto.hkdfSync("sha256", key, salt, info, 32));
const decode = (text, length) => {
    assert.equal(typeof text, "string");
    const result = Buffer.from(text, "base64");
    assert.equal(result.toString("base64"), text);
    if (length !== undefined) assert.equal(result.length, length);
    return result;
};
function seal(key, nonce, body, aad) {
    const cipher = crypto.createCipheriv("chacha20-poly1305", key, nonce, { authTagLength: 16 });
    cipher.setAAD(Buffer.from(aad));
    return Buffer.concat([cipher.update(body), cipher.final(), cipher.getAuthTag()]);
}
function open(key, nonce, body, aad) {
    assert.ok(body.length >= 16);
    const cipher = crypto.createDecipheriv("chacha20-poly1305", key, nonce, { authTagLength: 16 });
    cipher.setAAD(Buffer.from(aad));
    cipher.setAuthTag(body.subarray(-16));
    return Buffer.concat([cipher.update(body.subarray(0, -16)), cipher.final()]);
}

function createSessionPeer({ platform = ({ win32: "windows", darwin: "macos" })[process.platform] || process.platform,
    appVersion = process.env.BAKA_APP_VERSION || require("../../package.json").version } = {}) {
    const observed = { handshakes: [], requests: [] };
    const sessions = new Map();
    const nonces = new Set();
    return {
        observed,
        config(baseUrl) {
            return { baseUrl, keyVer: 1, serverPublicKey: serverPublicKey.toString("hex"),
                proofSecret: proofSecret.toString("hex"), deviceId: "fixture-device" };
        },
        handshake(request, response, body) {
            assert.equal(request.method, "POST");
            const outer = JSON.parse(body);
            const publicKey = decode(outer.clientPub, 32);
            const nonce = decode(outer.nonce, 12);
            assert.ok(Number.isSafeInteger(outer.ts));
            assert.ok(Math.abs(Date.now() - outer.ts) < 30000);
            const shared = crypto.diffieHellman({ privateKey, publicKey: crypto.createPublicKey({
                key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), publicKey]),
                format: "der", type: "spki",
            }) });
            const timestamp = Buffer.alloc(8);
            timestamp.writeBigInt64BE(BigInt(outer.ts));
            const salt = Buffer.concat([timestamp, nonce]);
            const aad = `ikun-hs|v1|k1|t${outer.ts}|${publicKey.toString("hex")}|${nonce.toString("hex")}`;
            const input = JSON.parse(open(derive(shared, salt, "ikun-app-v1-hs-req"), nonce,
                decode(outer.ciphertext), aad));
            assert.equal(input.platform, platform);
            assert.equal(input.appVer, appVersion);
            assert.equal(input.envFlags, 0);
            assert.equal(input.deviceId, "fixture-device");
            const proof = `ikun-proof-v1|1|1|${outer.ts}|${nonce.toString("hex")}|${publicKey.toString("hex")}|${input.deviceId}|${platform}|${input.appVer}|0`;
            assert.equal(input.proof, crypto.createHmac("sha256", proofSecret).update(proof).digest("hex"));
            observed.handshakes.push(input);
            const sessionId = crypto.randomBytes(16).toString("hex");
            sessions.set(sessionId, sessionKey);
            const responseNonce = crypto.randomBytes(12);
            const responseAad = `ikun-hs-resp|v1|k1|t${outer.ts}|${publicKey.toString("hex")}|${responseNonce.toString("hex")}`;
            const result = { sessionId, sessionKey: sessionKey.toString("base64"), serverTime: Date.now(), expiresIn: 1800 };
            response.setHeader("Content-Type", "application/json");
            response.end(JSON.stringify({ code: 200, nonce: responseNonce.toString("base64"), ciphertext:
                seal(derive(shared, salt, "ikun-app-v1-hs-resp"), responseNonce,
                    Buffer.from(JSON.stringify(result)), responseAad).toString("base64") }));
        },
        request(request, body) {
            const url = new URL(request.url, "http://localhost");
            const sid = request.headers["x-sid"];
            assert.ok(sessions.has(sid), "request must use a negotiated session");
            const nonce = decode(request.headers["x-nonce"], 12);
            const nonceId = `${sid}:${nonce.toString("hex")}`;
            assert.equal(nonces.has(nonceId), false, "session request nonce must be unique");
            nonces.add(nonceId);
            const timestamp = request.headers["x-ts"];
            assert.ok(Math.abs(Date.now() - Number(timestamp)) < 30000);
            const query = url.search.slice(1);
            const aad = `ikun-req|v1|${request.method}|${url.pathname}|${query}|${sid}|${timestamp}|${nonce.toString("hex")}`;
            let ciphertext = body;
            if (request.method === "GET") {
                assert.equal(body.length, 0);
                ciphertext = decode(request.headers["x-auth-tag"]);
            } else assert.equal(request.headers["content-type"], "application/octet-stream");
            const plain = open(derive(sessions.get(sid), Buffer.from(sid, "hex"), "ikun-app-v1-c2s"),
                nonce, ciphertext, aad);
            const input = plain.length ? JSON.parse(plain) : null;
            observed.requests.push({ path: url.pathname, method: request.method, body: input });
            return {
                body: input,
                respond(response, value, status = 200, tamper = false) {
                    const responseNonce = crypto.randomBytes(12);
                    const responseAad = `ikun-resp|v1|${request.method}|${url.pathname}|${query}|${sid}|${status}|${responseNonce.toString("hex")}`;
                    response.statusCode = status;
                    response.setHeader("X-Encrypted", "1");
                    response.setHeader("X-Nonce", responseNonce.toString("base64"));
                    response.setHeader("Content-Type", "application/octet-stream");
                    const ciphertext = seal(derive(sessions.get(sid), Buffer.from(sid, "hex"), "ikun-app-v1-s2c"),
                        responseNonce, Buffer.from(JSON.stringify(value)), responseAad);
                    if (tamper) ciphertext[0] ^= 1;
                    response.end(ciphertext);
                },
            };
        },
    };
}

module.exports = { createSessionPeer };
