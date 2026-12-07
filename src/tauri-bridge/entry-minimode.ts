import { installTauriBridge } from "./install";

try {
    installTauriBridge("minimode");
    void import("@renderer-minimode/document/index").catch(() => undefined);
} catch {
    // ignore
}
