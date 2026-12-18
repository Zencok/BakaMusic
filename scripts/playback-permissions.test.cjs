const assert = require("node:assert/strict");
const Module = require("node:module");
let check;
let request;
const session = {
    setPermissionCheckHandler(handler) { check = handler; },
    setPermissionRequestHandler(handler) { request = handler; },
    setDisplayMediaRequestHandler() {},
    webRequest: { onHeadersReceived() {} },
};
const original = Module._load;
Module._load = function (name, parent, isMain) {
    if (name === "electron") return { session: { defaultSession: session } };
    return original.call(this, name, parent, isMain);
};
const security = require("../src/main/electron-security.ts");
Module._load = original;
security.setupSessionSecurity();
const requester = { id: 1, getURL: () => "file:///application/main_window/index.html", once() {} };
security.setupMainWindowDisplayMedia({ webContents: requester });
const details = { isMainFrame: true, requestingUrl: requester.getURL() };
assert.equal(check(requester, "speaker-selection", "file://", details), true);
assert.equal(check(requester, "media", "file://", { ...details, mediaType: "audio" }), false);
assert.equal(check(requester, "speaker-selection", "file://", { ...details, isMainFrame: false }), false);
assert.equal(check(requester, "speaker-selection", "file://", { ...details, requestingUrl: "https://untrusted.invalid" }), false);
assert.equal(check({ ...requester, id: 2 }, "speaker-selection", "file://", details), false);
assert.equal(check(null, "speaker-selection", "file://", details), false);
const allowed = (who, permission, parameters) => {
    let result;
    request(who, permission, (value) => { result = value; }, parameters);
    return result;
};
assert.equal(allowed(requester, "speaker-selection", details), true);
assert.equal(allowed(requester, "media", { ...details, mediaTypes: ["audio"] }), false);
assert.equal(allowed(requester, "speaker-selection", { ...details, isMainFrame: false }), false);
assert.equal(allowed({ ...requester, id: 2 }, "speaker-selection", details), false);
const events = {};
const owner = { ...requester, setWindowOpenHandler(fn) { this.open = fn; }, on(name,fn) { events[name]=fn; } };
security.hardenWindow({webContents:owner},owner.getURL());
const named = {url:"about:blank",frameName:"baka-recognition"};
assert.equal(owner.open({...named,url:"https://untrusted.invalid"}).action,"deny");
assert.equal(owner.open({...named,frameName:"other"}).action,"deny");
const decision = owner.open(named);
assert.equal(decision.action,"allow");
assert.equal(decision.overrideBrowserWindowOptions.webPreferences.nodeIntegration,false);
const popupEvents = {};
const popup = {id:42,getURL:()=>"about:blank",setWindowOpenHandler(){},on(name,fn){popupEvents[name]=fn;}};
let closed, size;
events["did-create-window"]({webContents:popup,setBounds(dimensions){size=dimensions;},isDestroyed:()=>false,once(_,fn){closed=fn;}},named);
assert.equal(owner.open(named).action,"deny");
let prevented = false;
popupEvents["content-bounds-updated"]({preventDefault(){prevented=true;}},{x:-240,y:315,width:100,height:100});
assert.equal(prevented,true);
assert.deepEqual(size,{x:-240,y:315,width:58,height:58});
popupEvents["content-bounds-updated"]({preventDefault(){assert.fail("Full window must be resizable");}},{width:340,height:320});
assert.equal(allowed(popup,"media",{isMainFrame:true,mediaTypes:["audio"]}),true);
assert.equal(allowed(popup,"media",{isMainFrame:true,mediaTypes:["video"]}),false);
assert.equal(allowed(popup,"media",{isMainFrame:false,mediaTypes:["audio"]}),false);
assert.equal(allowed(popup,"speaker-selection",details),false);
closed();
assert.equal(allowed(popup,"media",{isMainFrame:true,mediaTypes:["audio"]}),false);
console.log("Playback permissions: only the live recognition popup can request microphone audio");
