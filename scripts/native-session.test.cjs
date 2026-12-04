const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const http = require("node:http");
const { once } = require("node:events");
const { client } = require("./plugin-runtime-smoke.cjs");
const { createSessionPeer } = require("./fixtures/session-peer.cjs");

async function main() {
    const peer = createSessionPeer();
    const failures = [];
    let connections = 0;
    const server = http.createServer(async (request, response) => {
        try {
            const chunks = [];
            for await (const chunk of request) chunks.push(chunk);
            const body = Buffer.concat(chunks);
            if (request.url === "/app/handshake") return peer.handshake(request, response, body);
            const encrypted = peer.request(request, body);
            encrypted.respond(response, { code: 200, echo: encrypted.body }, 200, request.url === "/app/tampered");
        } catch (error) {
            failures.push(error);
            response.statusCode = 500;
            response.end("fixture assertion failed");
        }
    });
    server.on("connection", () => { connections++; });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    const config = peer.config(`http://127.0.0.1:${server.address().port}`);
    const storageRoot = fs.mkdtempSync(path.join(os.tmpdir(), "baka-native-session-"));
    const code = `// @baka-provider 2
module.exports={manifest:{apiVersion:2,kind:'provider',author:'Fixture',sourceId:'fixture.session',id:'test.native.session',name:'Session fixture',version:'1.0.0',capabilities:['media.resolve']},handlers:{media:{resolve:async(r,sdk)=>{
switch(r.action){
case 'shape':return {frozen:Object.isFrozen(sdk.session),version:sdk.session.protocolVersion};
case 'open':return sdk.session.open(r.config);
case 'close':sdk.session.close(r.handle);return true;
case 'request':return sdk.session.request(r.handle,r.request);
case 'abort':{const task=sdk.session.start(r.handle,r.request);task.abort();return task.promise;}
case 'closePending':{const task=sdk.session.start(r.handle,r.request);sdk.session.close(r.handle);return task.promise;}
}
}}}};`;
    let service;
    try {
        service = client();
        const inspected = await service.call("inspect", { code, settings: {} });
        await service.call("load", { pluginId: inspected.id, code, settings: {}, storageRoot });
        const invoke = (request) => service.call("invoke", { pluginId: inspected.id, capability: "media.resolve", request });
        assert.equal(connections, 0, "inspection and installation must not perform network IO");
        assert.deepEqual(await invoke({ action: "shape" }), { frozen: true, version: 1 });
        let handle = await invoke({ action: "open", config });
        assert.equal(connections, 0, "opening a handle must remain lazy");
        const request = { method: "POST", path: "/app/getUrl", body: { authst: "fixture-user", musicId: "42" } };
        await assert.rejects(invoke({ action: "abort", handle, request }), /cancelled/);
        await assert.rejects(invoke({ action: "closePending", handle, request }), /cancelled/);
        await assert.rejects(invoke({ action: "request", handle, request }), /invalid session handle/);
        assert.equal(connections, 0, "cancelled operations must not reach transport");
        for (const field of ["platform", "appVer"]) {
            await assert.rejects(invoke({ action: "open", config: { ...config, [field]: "spoofed" } }));
        }
        handle = await invoke({ action: "open", config });
        const result = await invoke({ action: "request", handle, request });
        assert.equal(result.status, 200);
        assert.deepEqual(result.body, { code: 200, echo: request.body });
        assert.equal(peer.observed.handshakes.length, 1);
        const get = await invoke({ action: "request", handle,
            request: { method: "GET", path: "/app/status", query: "source=fixture&name=a%2Bb" } });
        assert.deepEqual(get.body, { code: 200, echo: null });
        assert.equal(peer.observed.handshakes.length, 1, "warm requests reuse the encrypted session");
        await assert.rejects(invoke({ action: "request", handle,
            request: { method: "POST", path: "/app/tampered", body: { synthetic: true } } }), /decrypt|authentication|session/i);
        await invoke({ action: "close", handle });
        await assert.rejects(invoke({ action: "request", handle, request }), /invalid session handle/);
        assert.equal(peer.observed.requests.length, 3);
        assert.deepEqual(failures, [], "independent cryptographic wire assertions must pass");
        console.log("native-session: native SDK, encrypted handshake, installed metadata, warm requests, cancellation and tampering passed (local HTTP only)");
    } finally {
        if (service) await service.close();
        server.closeAllConnections();
        await new Promise((resolve) => server.close(resolve));
        fs.rmSync(storageRoot, { recursive: true, force: true });
    }
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
