const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");

/** Exercise the packaged React UI, real IPC, IndexedDB and migration coordinator. */
module.exports = async function verifyPluginMigrationUI(session, { providerId, screenshotDirectory }) {
    const capture = async (name) => {
        if (!screenshotDirectory) return;
        await fs.mkdir(screenshotDirectory, { recursive: true });
        const screenshot = await session.send("Page.captureScreenshot", { format: "png" });
        await fs.writeFile(path.join(screenshotDirectory, name), Buffer.from(screenshot.data, "base64"));
    };
    await session.evaluate('location.hash = "/main/plugin-manager-view"', "open plugin manager");
    await session.waitForState(`(() => ({
        ready: !!document.querySelector(".retired-plugin-card"),
        title: document.querySelector(".retired-plugin-identity h3")?.textContent,
        tabs: document.querySelectorAll(".plugin-manager-tabs [role=tab]").length,
        importActions: document.querySelectorAll(".plugin-manager-import-actions button").length,
        importAction: !!document.querySelector(".plugin-manager-install-button"),
        logButton: !!document.querySelector(".plugin-manager-log-button"),
        logClosed: !document.querySelector(".plugin-log-console-dialog"),
        batchAction: !!document.querySelector(".plugin-manager-batch-toggle"),
        sharedHeader: !!document.querySelector(".plugin-manager-header.discovery-page-header .discovery-page-heading h1"),
        nativeSelect: !!document.querySelector(".plugin-manager-import-toolbar select"),
    }))()`, {
        ready: true,
        title: "Package legacy QQ",
        tabs: 2,
        importActions: 2,
        importAction: true,
        logButton: true,
        logClosed: true,
        batchAction: true,
        sharedHeader: true,
        nativeSelect: false,
    }, "readable legacy cards and compact plugin manager");
    await session.waitForState(`(() => {
        const heading = document.querySelector(".plugin-manager-heading").getBoundingClientRect();
        const tools = document.querySelector(".plugin-manager-import-actions").getBoundingClientRect();
        const page = document.querySelector(".plugin-manager-content").getBoundingClientRect();
        return { rightAligned: tools.right <= page.right + 1 && tools.left > heading.left, belowTitle: tools.top >= heading.bottom };
    })()`, { rightAligned: true, belowTitle: true }, "plugin import actions stay on the right below the title");
    await session.waitForState('({separateSection:!!document.querySelector(".resolver-bindings"), eyebrow:document.querySelector(".plugin-manager-heading .discovery-page-eyebrow")?.textContent, cardPicker:!!document.querySelector(".plugin-card .resolver-binding-select")})', {separateSection:false, eyebrow:"PLUGIN LIBRARY", cardPicker:true}, "resolver control is inline and header includes English eyebrow");
    await capture("plugin-manager-migration.png");
    await session.evaluate('document.querySelector("#plugin-manager-import-format").click()', "open themed import format selector");
    await session.waitForState('({count:document.querySelectorAll(".plugin-manager-format-option").length})', { count: 3 }, "all themed import formats render");
    const opaqueFormat = await session.evaluate(`(() => {
        const menu = document.querySelector(".plugin-manager-format-options");
        const canvas = document.createElement("canvas");
        const context = canvas.getContext("2d");
        context.fillStyle = getComputedStyle(menu).backgroundColor;
        context.fillRect(0, 0, 1, 1);
        return context.getImageData(0, 0, 1, 1).data[3];
    })()`, "import dropdown has a readable opaque background");
    assert.ok(opaqueFormat >= 242, "theme dropdown background must not expose overlapping page text");
    await capture("plugin-manager-import-format.png");
    await session.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await session.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await session.waitForState('({closed:!document.querySelector(".plugin-manager-format-options")})', { closed: true }, "format selector dismisses with Escape");
    await session.evaluate(`(() => {
        const button = document.querySelector(".plugin-manager-log-button");
        button.focus(); button.click();
    })()`, "open separate plugin log dialog");
    await session.waitForState('({open:!!document.querySelector(".plugin-log-console-dialog[aria-modal=true]")})', { open: true }, "logs retain separate modal");
    await capture("plugin-manager-logs.png");
    await session.evaluate('document.querySelector(".plugin-log-level-select").click()', "open log level filter");
    await session.waitForState('({open:!!document.querySelector(".plugin-log-level-options")})', { open: true }, "log filter opens");
    const escape = async () => {
        await session.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
        await session.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    };
    await escape();
    await session.waitForState('({open:!!document.querySelector(".plugin-log-console-dialog"), filter:!!document.querySelector(".plugin-log-level-options")})', { open: true, filter: false }, "first Escape dismisses log filter");
    await escape();
    await session.waitForState('({open:!!document.querySelector(".plugin-log-console-dialog"), focus:document.activeElement?.classList.contains("plugin-manager-log-button")})', { open: false, focus: true }, "second Escape closes logs and restores focus");
    await session.evaluate('document.querySelector(".plugin-manager-batch-toggle").click()', "enter plugin batch mode");
    await session.waitForState('({ready:!!document.querySelector(".plugin-manager-batch-toolbar input[type=checkbox]")})', { ready: true }, "batch controls render");
    await session.evaluate('document.querySelector(".plugin-manager-batch-toolbar input[type=checkbox]").click()', "select all visible plugins");
    await session.waitForState(`(() => ({
        allSelected: [...document.querySelectorAll(".plugin-card-selection")].every(node => node.checked),
        hasRows: document.querySelectorAll(".plugin-card-selection").length > 0,
    }))()`, { allSelected: true, hasRows: true }, "batch selection reaches plugin rows");
    await capture("plugin-manager-batch.png");
    await session.evaluate('document.querySelector(".plugin-manager-batch-exit").click()', "leave plugin batch mode");

    await session.evaluate(`(async () => {
        const open = name => new Promise((resolve,reject) => {
            const request=indexedDB.open(name); request.onsuccess=()=>resolve(request.result); request.onerror=()=>reject(request.error);
        });
        const db=await open("musicSheetDB");
        await new Promise((resolve,reject)=> {
            const tx=db.transaction(["sheets","musicStore","sheetMusic"],"readwrite");
            tx.oncomplete=resolve;tx.onabort=()=>reject(tx.error);tx.onerror=()=>reject(tx.error);
            tx.objectStore("sheets").put({id:"package-migration",platform:"本地",title:"Kept playlist",createAt:1});
            tx.objectStore("musicStore").put({platform:"Legacy QQ",id:7,title:"Kept song",artist:"Kept artist",$$ref:1,opaque:{platform:"Legacy QQ"}});
            tx.objectStore("sheetMusic").put({sheetId:"package-migration",platform:"Legacy QQ",musicId:7,position:0,addedAt:1,batchIndex:0,manual:true,sourceKeys:[]});
        }); db.close();
    })()`, "seed retained legacy playlist");
    await session.evaluate('document.querySelector(".retired-plugin-actions .retired-plugin-migrate-button").click()', "expand migration targets");
    await session.evaluate('document.querySelector(".retired-plugin-target-button").click()', "open themed migration target picker");
    await session.waitForState('({ready:!!document.querySelector(".retired-plugin-target [role=option]")})', { ready: true }, "migration targets render");
    const targetOptions = await session.evaluate(`(() => {
        return [...document.querySelectorAll(".retired-plugin-target [role=option]")].map(option=>option.textContent).filter(text=>text.includes("Package"));
    })()`, "migration excludes LX resolver targets");
    assert.deepEqual(targetOptions, ["Package provider"]);
    await session.evaluate('[...document.querySelectorAll(".retired-plugin-target [role=option]")].find(node=>node.textContent.includes("Package provider")).click()', "select matching replacement");
    await session.waitForState('({ready:!document.querySelector(".retired-plugin-target-controls > .retired-plugin-migrate-button").disabled})', { ready: true }, "replacement selection ready");

    await session.send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 820, deviceScaleFactor: 1, mobile: false });
    await session.waitForState(`(() => {
        const page=document.querySelector(".plugin-manager-content");
        return {fits:page.scrollWidth<=page.clientWidth+1, cardFits:document.querySelector(".retired-plugin-card").scrollWidth<=page.clientWidth+1};
    })()`, { fits: true, cardFits: true }, "narrow plugin manager without horizontal overflow");
    await capture("plugin-manager-migration-narrow.png");
    await session.send("Emulation.clearDeviceMetricsOverride");

    await session.evaluate('document.querySelector(".retired-plugin-target-controls > .retired-plugin-migrate-button").click()', "confirm replacement migration");
    await session.waitForState('({open:!!document.querySelector(".modal--reconfirm")})', { open: true }, "migration confirmation opens");
    await session.evaluate('document.querySelector(".modal--reconfirm [data-type=dangerButton]").click()', "run retained data migration");
    await session.waitForState('({complete:!document.querySelector(".retired-plugin-card"), error:!!document.querySelector(".retired-plugin-error")})', { complete: true, error: false }, "migration completes through UI");
    const migrated = await session.evaluate(`(async () => {
        const db=await new Promise((resolve,reject)=>{const r=indexedDB.open("musicSheetDB");r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error);});
        const result=await new Promise((resolve,reject)=>{
            const tx=db.transaction(["sheets","musicStore","sheetMusic"],"readonly");
            const out={};tx.oncomplete=()=>resolve(out);tx.onabort=()=>reject(tx.error);
            const request=(table,key,name)=>{const r=tx.objectStore(table).get(key);r.onsuccess=()=>out[name]=r.result??null;};
            request("musicStore",[${JSON.stringify(providerId)},7],"song");
            request("musicStore",["Legacy QQ",7],"oldSong");
            request("sheetMusic",["package-migration",${JSON.stringify(providerId)},7],"relation");
            request("sheets","package-migration","sheet");
        });db.close();return result;
    })()`, "verify migrated playlist persistence");
    assert.equal(migrated.song.title, "Kept song");
    assert.equal(migrated.song.artist, "Kept artist");
    assert.equal(migrated.song.id, 7);
    assert.equal(migrated.song.platform, providerId);
    assert.equal(migrated.song.opaque.platform, "Legacy QQ", "Provider-owned opaque data is preserved");
    assert.equal(migrated.oldSong, null);
    assert.equal(migrated.relation.musicId, 7);
    assert.equal(migrated.sheet.title, "Kept playlist");

    await session.waitForState('({visible:!!document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button")})', { visible: true }, "provider resolver choice is visible without expanding a disclosure");
    const originalResolverName = await session.evaluate('document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button span").textContent', "retain original resolver label without replacing the application registry subscription");
    await session.evaluate('document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button").click()', "choose a provider playback resolver");
    await session.waitForState('({ready:[...document.querySelectorAll(".resolver-binding-select [role=option]")].some(node=>node.textContent.includes("Package resolver"))})', { ready: true }, "compatible resolver option is offered");
    await capture("plugin-manager-resolver-picker.png");
    await session.evaluate('[...document.querySelectorAll(".resolver-binding-select [role=option]")].find(node=>node.textContent.includes("Package resolver")).click()', "apply provider resolver choice");
    await session.waitForState(`({
        applied: document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button")?.textContent.includes("Package resolver"),
        ready: !!document.querySelector("#plugin-manager-tab-resolver:enabled"),
    })`, { applied: true, ready: true }, "provider playback resolver persists and tabs unlock");
    await session.evaluate('document.querySelector("#plugin-manager-tab-resolver").click()', "show resolver plugin tab");
    await session.waitForState(`(() => ({
        selected:document.querySelector("#plugin-manager-tab-resolver")?.getAttribute("aria-selected"),
        hasOriginalLX:[...document.querySelectorAll(".plugin-card-title")].some(node=>node.textContent.includes("Package original LX")),
        hasRetiredCards:!!document.querySelector(".retired-plugin-card"),
    }))()`, { selected: "true", hasOriginalLX: true, hasRetiredCards: false }, "original LX stays installed separately");
    await session.evaluate('[...document.querySelectorAll(".plugin-card")].find(node=>node.textContent.includes("Package resolver")).querySelector(".resolver-binding-apply").click()', "apply resolver to all compatible providers");
    await session.waitForState(`({
        ready: !!document.querySelector(".resolver-binding-result")?.textContent,
        busy: !!document.querySelector(".plugin-card-resolver[aria-busy=true]"),
        unlocked: !!document.querySelector("#plugin-manager-tab-provider:enabled"),
    })`, { ready: true, busy: false, unlocked: true }, "resolver bulk application completes");
    await capture("plugin-manager-lx.png");
    await session.evaluate('document.querySelector("#plugin-manager-tab-provider").click()', "return to provider bindings");
    await session.evaluate('document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button").click()', "restore original resolver through its picker");
    await session.waitForState('({ready:!!document.querySelector(".resolver-binding-select [role=option]")})', { ready: true }, "resolver picker opens for restoration");
    await session.evaluate(`[...document.querySelectorAll(".resolver-binding-select [role=option]")].find(node => node.textContent === ${JSON.stringify(originalResolverName)}).click()`, "restore original resolver after UI checks");
    await session.waitForState(`({restored:document.querySelector(".plugin-card .resolver-binding-select .plugin-card-resolver-button span")?.textContent === ${JSON.stringify(originalResolverName)}})`, { restored: true }, "original resolver restored");
    // A different origin may still contain old data after main deleted the package.
    // Recreate that state before this origin has acknowledged startup replay.
    await session.evaluate(`(async () => {
        const db=await new Promise((resolve,reject)=>{const r=indexedDB.open("musicSheetDB");r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error);});
        await new Promise((resolve,reject)=>{
            const tx=db.transaction(["musicStore","sheetMusic"],"readwrite");tx.oncomplete=resolve;tx.onabort=()=>reject(tx.error);
            for(const id of [8,"8"]) {
                tx.objectStore("musicStore").put({platform:"Legacy QQ",id,title:"Replay track",$$ref:1});
                tx.objectStore("sheetMusic").put({sheetId:"package-migration",platform:"Legacy QQ",musicId:id,position:1,addedAt:1,batchIndex:1});
            }
        });db.close();
        // Page.reload can return while this document still has a mounted app.
        document.documentElement.dataset.beforeMigrationReload = "true";
    })()`, "seed another origin's legacy identities after package cleanup");
    await session.send("Page.reload", { ignoreCache: true });
    await session.waitForState(`({
        ready: !document.documentElement.dataset.beforeMigrationReload && !!document.querySelector(".app-container"),
    })`, { ready: true }, "wait for the reloaded app after startup migration");
    const replayed = await session.evaluate(`(async()=>{
        const open=name=>new Promise((resolve,reject)=>{const r=indexedDB.open(name);r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error);});
        const db=await open("musicSheetDB");
        const songs=await new Promise((resolve,reject)=>{const r=db.transaction("musicStore").objectStore("musicStore").getAll();r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error);});db.close();
        const migrated=songs.filter(item=>item.platform===${JSON.stringify(providerId)}&&(item.id===8||item.id==="8"));
        const journal=await open("pluginMigrationDB");
        const count=await new Promise((resolve,reject)=>{const r=journal.transaction("completed").objectStore("completed").count();r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error);});journal.close();
        return {typedIds:migrated.map(item=>typeof item.id).sort(),canonical:migrated.every(item=>item.providerId===item.platform&&item.kind==="music"),old:songs.some(item=>item.platform==="Legacy QQ"),acknowledged:count>0};
    })()`, "verify durable automatic replay and typed canonical identities");
    assert.deepEqual(replayed, {typedIds:["number","string"],canonical:true,old:false,acknowledged:true});
    return { readableLegacyName: true, migratedPlaylist: true, numericIdPreserved: true, startupReplay: true, lxRetained: true, narrowLayout: true, batchSelection: true, separateLogs: true, rightAlignedImports: true, resolverSelection: true, resolverApplyAll: true };
};
