import { installTauriBridge } from "./install";

try {
    installTauriBridge("lyrics");
    void import("@renderer-lrc/document/index").catch(() => undefined);
} catch {
    // ignore
}
