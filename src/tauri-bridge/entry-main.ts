import { installTauriBridge } from "./install";

function showFatalError(err: unknown) {
    const root = document.getElementById("root");
    if (!root) return;
    const message = err instanceof Error ? `${err.message}\n${err.stack ?? ""}` : String(err);
    root.innerHTML = `<pre style="padding:24px;color:#e53935;font-family:monospace;white-space:pre-wrap;user-select:text;">BakaMusic failed to initialize:\n\n${message.replace(/</g, "&lt;")}</pre>`;
}

try {
    installTauriBridge("main");
    void import("@renderer/document/index").catch(showFatalError);
} catch (err) {
    showFatalError(err);
}
