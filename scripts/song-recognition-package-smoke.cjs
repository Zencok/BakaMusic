const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

// Exercise the packaged host contract locally. No provider credentials, private
// endpoints or captured audio are sent to a service during this smoke test.
module.exports = async function prepareRecognitionSmoke(writePlugin, origin) {
    const fixture = id => `// @baka-provider 2
module.exports={manifest:{apiVersion:2,id:"cc.baka.${id}",kind:"provider",sourceId:"${id}.v1",name:"Smoke ${id}",author:"BakaMusic",version:"1.0.0",capabilities:["search","entities.get","media.resolve","recognition.identify"],supportedQualities:["128k"]},handlers:{
search:()=>({items:[],isEnd:true}),
recognition:{identify:({payload:p})=>{
    if("${id}"==="wy" ? (!p.audioFP||p.duration!==3||p.audioBase64) :
      (p.audioBase64.length!==64000||p.format!=="s16le"||p.channels!==1||p.sampleRate!==8000))throw Error("Invalid audio");
    return {candidates:[{id:"12345",title:"Recognition smoke ${id}",artist:"Fixture",type:"music"}]};
}},
entities:{get:r=>({...r.entity,artwork:"${origin}/pixel.png",qualities:{"128k":{size:123456}}})},
media:{resolve:()=>({url:"${origin}/native-audio.wav",headers:{"x-bakamusic-smoke":"chromium"},quality:"128k"})}
}};`;
    return {
        handle: () => false,
        async run(session) {
            if (process.platform !== "win32") return { skipped: "Windows loopback required" };
            for (const id of ["kg","wy"]) {
                const file = await writePlugin("cc.baka." + id,fixture(id));
                await session.evaluate(`window["@shared/plugin-manager"].installPluginFromLocal(${JSON.stringify(file)}, {kind:"v2"})`, "install recognition fixture");
            }
            await session.send("Page.bringToFront");
            await session.evaluate(`(() => {
                localStorage.setItem("recognition.source","uninstalled");
                const button = [...document.querySelectorAll('.header-button')].find(node => /识曲|識曲|recognition/i.test(node.getAttribute('aria-label') || ''));
                if (!button) throw Error("Missing recognition action");
                button.click();
            })()`, "open global recognition");
            const port = new URL(session.webSocketUrl).port;
            let target;
            for (let i=0; i<50 && !target; i++) {
                await new Promise(resolve => setTimeout(resolve,100));
                const pages = await (await fetch("http://127.0.0.1:"+port+"/json/list")).json();
                target = pages.find(page => page.type==="page" && page.url==="about:blank");
            }
            assert.ok(target,"Recognition window missing");
            const child = new session.constructor(target.webSocketDebuggerUrl);
            await child.connect();
            try {
                await child.send("Page.bringToFront");
                await child.waitForState('document.querySelectorAll(".platforms button").length',2,"two sources");
                assert.equal(await child.evaluate('document.querySelector(".audio-modes button:last-child").getAttribute("aria-pressed")'),"true");
                assert.equal(await child.evaluate('document.querySelector(".recognize").disabled'),false);
                await child.evaluate('document.querySelector("header button").click()');
                await child.waitForState('!!document.querySelector(".recognition-ball")',true,"collapse");
                await child.waitForState('innerWidth <= 60 && innerHeight <= 60', true, "compact window");
                const before = await child.evaluate("screenX");
                await child.send("Input.dispatchMouseEvent", { type:"mousePressed", x:25, y:25, button:"left", buttons:1, clickCount:1 });
                await child.send("Input.dispatchMouseEvent", { type:"mouseMoved", x:48, y:25, button:"left", buttons:1 });
                await child.waitForState("screenX !== " + before, true, "ball drag");
                await child.send("Input.dispatchMouseEvent", { type:"mouseReleased", x:25, y:25, button:"left", clickCount:1 });
                await child.send("Input.dispatchMouseEvent", { type:"mousePressed", x:29, y:29, button:"left", buttons:1, clickCount:1 });
                await child.send("Input.dispatchMouseEvent", { type:"mouseReleased", x:29, y:29, button:"left", clickCount:1 });
                await child.waitForState('!!document.querySelector(".recognize")',true,"restore");
                await child.waitForState("innerWidth === 340", true, "restored card width");
                assert.equal(await child.evaluate(`(() => {
                    const rect = document.querySelector(".recognize").getBoundingClientRect();
                    const bg = getComputedStyle(document.querySelector(".modal--song-recognition-container")).backgroundColor;
                    return Math.abs(rect.left + rect.width / 2 - innerWidth / 2) < 1 && bg.startsWith("rgb(");
                })()`), true, "opaque centered recognition card");
                // Verify real permission and loopback track, then substitute a
                // deterministic local oscillator so silent CI machines can match.
                await child.evaluate(`(() => {
                    const devices=navigator.mediaDevices;
                    const acquire=devices.getDisplayMedia.bind(devices);
                    window.opens=0;
                    devices.getDisplayMedia=async constraints=>{
                        const stream=await acquire(constraints);
                        window.opens++;
                        if(!stream.getAudioTracks().length) throw Error("No loopback track");
                        stream.getTracks().forEach(t=>t.stop());
                        const ctx=window.fixtureContext=new AudioContext();
                        const dest=ctx.createMediaStreamDestination();
                        const osc=ctx.createOscillator();
                        osc.connect(dest);
                        osc.start();
                        await ctx.resume();
                        window.testStream=dest.stream;
                        return dest.stream;
                    };
                })()`);
                for (const id of ["kg","wy"]) {
                    await child.evaluate(`document.querySelector('.platforms button[title="Smoke ${id}"]').click()`);
                    const click = await child.send("Runtime.evaluate", {
                        expression: 'document.querySelector(".recognize").click()', userGesture:true,
                    });
                    assert.ok(!click.exceptionDetails);
                    await child.waitForState(`(() => {
                        const status=document.querySelector('.status')?.textContent;
                        const row=document.querySelector('.result-play');
                        if(!row&&!document.querySelector('.audio-modes button:disabled'))throw Error(status);
                        return !!row?.textContent.includes("Recognition smoke ${id}");
                    })()`,true,"recognize "+id);
                }
                assert.equal(await child.evaluate("window.opens"),1);
                await child.waitForState(`(() => {
                    const results=document.querySelector(".song-recognition-results");
                    return !results.getAnimations().length && results.getBoundingClientRect().bottom <= innerHeight;
                })()`, true, "expanded results fit the window");
                const dir=process.env.BAKAMUSIC_SMOKE_SCREENSHOT_DIR;
                if(dir){
                    fs.mkdirSync(dir,{recursive:true});
                    const image=await child.send("Page.captureScreenshot",{format:"png"});
                    fs.writeFileSync(path.join(dir,"song-recognition.png"),Buffer.from(image.data,"base64"));
                }
                await child.evaluate('document.querySelector(".song-recognition-actions button:nth-child(2)").click()');
                await child.waitForState('!!document.querySelector(".is-favorite")',true,"favorite result");
                await child.evaluate('document.querySelector(".result-play").click()');
                await child.waitForState('!document.querySelector(".result-play")?.disabled',true,"play result");
                await child.evaluate('document.querySelector(".audio-modes button").click()');
                await child.waitForState('window.testStream.getAudioTracks()[0].readyState',"ended","release on microphone switch");
                await child.evaluate('window.fixtureContext.close()');
                await child.evaluate('setTimeout(()=>window.close(),0)');
                return { loopbackGrant:true, syntheticAudio:true, kgPcm:true, wyFingerprint:true, favorite:true, playback:true };
            } finally { child.close(); }
        },
    };
};
