import {
    app,
    BrowserWindow,
    desktopCapturer,
    session,
    webContents,
} from "electron";

const productionCsp = [
    "default-src 'self'",
    "script-src 'self'",
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob: file: bakamusic-theme: https: http:",
    "media-src 'self' data: blob: file: bakamusic-theme: bakamusic-stream: https: http:",
    "font-src 'self' data: file: bakamusic-theme:",
    "connect-src 'self' bakamusic-stream: https: http: ws: wss:",
    "worker-src 'self' blob:",
    "frame-src 'self' data: blob: bakamusic-theme:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
].join("; ");

const developmentCsp = [
    "default-src 'self'",
    "script-src 'self' 'unsafe-eval'",
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob: file: bakamusic-theme: https: http:",
    "media-src 'self' data: blob: file: bakamusic-theme: bakamusic-stream: https: http:",
    "font-src 'self' data: file: bakamusic-theme:",
    "connect-src 'self' bakamusic-stream: https: http: ws: wss:",
    "worker-src 'self' blob:",
    "frame-src 'self' data: blob: bakamusic-theme:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
].join("; ");

let sessionSecurityConfigured = false;
let displayMediaOwnerId: number | null = null;
let recognitionWindow: BrowserWindow | undefined;

function isRecognitionDocument(requester: Electron.WebContents | null, isMainFrame: boolean) {
    return isMainFrame && !!recognitionWindow && !recognitionWindow.isDestroyed()
        && requester === recognitionWindow.webContents && requester.getURL() === "about:blank";
}

function setResponseHeader(
    headers: Record<string, string[]>,
    name: string,
    values: string[],
) {
    for (const key of Object.keys(headers)) {
        if (key.toLocaleLowerCase() === name.toLocaleLowerCase()) {
            delete headers[key];
        }
    }
    headers[name] = values;
}

function allowRendererReadableMediaCors(
    details: Electron.OnHeadersReceivedListenerDetails,
    responseHeaders: Record<string, string[]>,
) {
    if (
        details.resourceType !== "image"
        && details.resourceType !== "media"
    ) {
        return;
    }
    try {
        const target = new URL(details.url);
        if (target.protocol !== "https:" && target.protocol !== "http:") {
            return;
        }
        // Artwork and decoded audio are intentionally readable by the renderer
        // for palette extraction and the local Web Audio pitch-shift graph.
        setResponseHeader(responseHeaders, "Access-Control-Allow-Origin", ["*"]);
    } catch {
        // Ignore malformed response URLs.
    }
}

function isSameApplicationDocument(targetUrl: string, entryUrl: string) {
    try {
        const target = new URL(targetUrl);
        const entry = new URL(entryUrl);
        if (target.protocol !== entry.protocol) {
            return false;
        }
        if (entry.protocol === "file:") {
            return target.hostname === entry.hostname
                && target.pathname === entry.pathname
                && target.search === entry.search;
        }
        return target.origin === entry.origin
            && target.pathname === entry.pathname
            && target.search === entry.search;
    } catch {
        return false;
    }
}

export function setupSessionSecurity() {
    if (sessionSecurityConfigured) {
        return;
    }
    sessionSecurityConfigured = true;

    const appSession = session.defaultSession;
    appSession.setPermissionCheckHandler((requester, permission, _origin, details) => (
        (permission === "media" && details.mediaType === "audio" && isRecognitionDocument(requester, details.isMainFrame)) || permission === "speaker-selection"
        && requester?.id === displayMediaOwnerId
        && details.isMainFrame
        && typeof details.requestingUrl === "string"
        && isSameApplicationDocument(details.requestingUrl, requester.getURL())
    ));
    appSession.setPermissionRequestHandler((requester, permission, callback, details) => {
        const mediaTypes = "mediaTypes" in details ? details.mediaTypes : undefined;
        if (isRecognitionDocument(requester, details.isMainFrame)) {
            callback(permission === "display-capture" || (permission === "media"
                && Array.isArray(mediaTypes) && (mediaTypes.length === 0
                    || (mediaTypes.length === 1 && mediaTypes[0] === "audio"))));
            return;
        }
        const allowDisplayCapture = (
            permission === "display-capture"
            || (
                permission === "media"
                && Array.isArray(mediaTypes)
                && mediaTypes.length === 0
            )
        )
            && displayMediaOwnerId === requester.id
            && details.isMainFrame
            && isSameApplicationDocument(details.requestingUrl, requester.getURL());
        const allowSpeakerSelection = permission === "speaker-selection"
            && requester.id === displayMediaOwnerId
            && details.isMainFrame
            && isSameApplicationDocument(details.requestingUrl, requester.getURL());
        callback(allowDisplayCapture || allowSpeakerSelection);
    });
    appSession.webRequest.onHeadersReceived((details, callback) => {
        const responseHeaders = { ...details.responseHeaders };
        allowRendererReadableMediaCors(details, responseHeaders);
        if (details.resourceType === "mainFrame" || details.resourceType === "subFrame") {
            setResponseHeader(responseHeaders, "Content-Security-Policy", [
                app.isPackaged ? productionCsp : developmentCsp,
            ]);
        }
        callback({ responseHeaders });
    });
}

/** 仅允许主窗口在用户点击后获取默认屏幕的系统回环音频。 */
export function setupMainWindowDisplayMedia(mainWindow: BrowserWindow) {
    const ownerId = mainWindow.webContents.id;
    displayMediaOwnerId = ownerId;
    mainWindow.webContents.once("destroyed", () => {
        if (displayMediaOwnerId === ownerId) {
            displayMediaOwnerId = null;
        }
    });
    session.defaultSession.setDisplayMediaRequestHandler((request, callback) => {
        const frame = request.frame;
        const requester = frame ? webContents.fromFrame(frame) : undefined;
        if (
            !frame
            || frame.parent !== null
            || (requester?.id !== ownerId && !isRecognitionDocument(requester ?? null, true))
            || mainWindow.isDestroyed()
            || !request.userGesture
            || !request.videoRequested
            || !request.audioRequested
            || process.platform !== "win32"
        ) {
            callback({});
            return;
        }
        void desktopCapturer.getSources({
            types: ["screen"],
            thumbnailSize: { width: 0, height: 0 },
            fetchWindowIcons: false,
        }).then((sources) => {
            if (mainWindow.isDestroyed() || !sources[0]) {
                callback({});
                return;
            }
            callback({
                video: sources[0],
                audio: "loopback",
            });
        }).catch(() => callback({}));
    });
}

export function hardenWindow(window: BrowserWindow, entryUrl: string) {
    // Only the trusted main document can host the single, local React portal.
    window.webContents.setWindowOpenHandler(({ url, frameName }) => {
        if (window.webContents.id === displayMediaOwnerId && url === "about:blank"
            && frameName === "baka-recognition" && !recognitionWindow
            && isSameApplicationDocument(window.webContents.getURL(), entryUrl)) {
            return {
                action: "allow",
                overrideBrowserWindowOptions: {
                    width: 340, height: 320, frame: false, alwaysOnTop: true,
                    transparent: true, hasShadow: false, skipTaskbar: true,
                    maximizable: false, fullscreenable: false, autoHideMenuBar: true,
                    webPreferences: {
                        sandbox: true, contextIsolation: true, nodeIntegration: false,
                        webSecurity: true, webviewTag: false, backgroundThrottling: false,
                    },
                },
            };
        }
        return { action: "deny" };
    });

    window.webContents.on("did-create-window", (child, details) => {
        if (details.frameName !== "baka-recognition" || window.webContents.id !== displayMediaOwnerId) return;
        recognitionWindow = child;
        child.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
        // Chromium clamps resizeTo to 100 CSS pixels. Keep the native hit
        // area as small as the folded button so it cannot block other apps.
        child.webContents.on("content-bounds-updated", (event, bounds) => {
            if (bounds.width <= 100 && bounds.height <= 100) {
                event.preventDefault();
                child.setBounds({ x: bounds.x, y: bounds.y, width: 58, height: 58 });
            }
        });
        child.webContents.on("will-navigate", event => event.preventDefault());
        child.webContents.on("will-attach-webview", event => event.preventDefault());
        child.once("closed", () => {
            if (recognitionWindow === child) recognitionWindow = undefined;
        });
    });
    window.webContents.on("will-navigate", (event, url) => {
        if (!isSameApplicationDocument(url, entryUrl)) {
            event.preventDefault();
        }
    });
    window.webContents.on("will-attach-webview", (event) => {
        event.preventDefault();
    });
}
