import { app, ipcMain } from "electron";
import { IWindowManager } from "@/types/window-manager";
import { AudioRuntimeClient, audioRuntimePath } from "@/common/audio-runtime-client";
import { resolveManagedMediaProxyUrl, ServiceName } from "@shared/service-manager/common";
import getResourcePath from "@/common/get-resource-path";
import { assertIpcPayload, assertIpcSender, assertPlainObject, assertString, assertUrl } from "@shared/ipc-security/main";

class ServiceManager {
    private windowManager!: IWindowManager;
    private client: AudioRuntimeClient | null = null;
    private hosts: Partial<Record<ServiceName, string | null>> = {};

    private publishHost(serviceName: ServiceName, host: string | null) {
        this.hosts[serviceName] = host;
        const window = this.windowManager?.mainWindow;
        if (window && !window.isDestroyed()) {
            window.webContents.send("@shared/service-manager/host-changed", serviceName, host);
        }
    }

    // The Rust proxy starts lazily with the first registration.
    startService(_serviceName: ServiceName) {
        return;
    }

    stopService(_serviceName: ServiceName) {
        this.client?.dispose();
        this.client = null;
        for (const serviceName of [ServiceName.MflacProxy, ServiceName.LunaProxy]) {
            this.publishHost(serviceName, null);
        }
    }

    resolveManagedMediaProxyUrl(value: string) {
        return resolveManagedMediaProxyUrl(value, this.hosts);
    }

    private async register(kind: "qmc" | "cenc", src: string, key: string, headers?: Record<string, string>): Promise<string> {
        this.validateStreamRegistration(src, key, headers);
        const client: AudioRuntimeClient = this.client ??= new AudioRuntimeClient(audioRuntimePath(getResourcePath("")), undefined, () => {
            if (this.client !== client) return;
            for (const serviceName of [ServiceName.MflacProxy, ServiceName.LunaProxy]) {
                this.publishHost(serviceName, null);
            }
        });
        const result = await client.call<{ localUrl: string; host: string }>("encrypted_media.register", {
            kind, src, key, headers: headers ?? {},
        }, 30_000);
        if (this.client !== client) throw new Error("Encrypted media service stopped");
        const serviceName = kind === "qmc" ? ServiceName.MflacProxy : ServiceName.LunaProxy;
        // Only URLs returned by our managed Rust runtime can establish trust.
        const local = new URL(result.localUrl);
        const host = new URL(result.host);
        if (host.protocol !== "http:" || host.hostname !== "127.0.0.1" || host.username || host.password
            || host.pathname !== "/" || host.search || host.hash || local.origin !== host.origin
            || !resolveManagedMediaProxyUrl(result.localUrl, { [serviceName]: result.host })) {
            throw new Error("Invalid encrypted media runtime endpoint");
        }
        this.publishHost(serviceName, result.host);
        return result.localUrl;
    }

    registerMflacStream(src: string, ekey: string, headers?: Record<string, string>): Promise<string> {
        return this.register("qmc", src, ekey, headers);
    }

    registerLunaStream(src: string, cek: string, headers?: Record<string, string>): Promise<string> {
        return this.register("cenc", src, cek, headers);
    }

    setup(windowManager: IWindowManager) {
        this.windowManager = windowManager;
        app.on("before-quit", () => this.stopService(ServiceName.MflacProxy));
        ipcMain.handle("@shared/service-manager/mflac-proxy/register-stream", async (event, src, ekey, headers) => {
            assertIpcSender(event, ["main"]);
            return this.registerMflacStream(src, ekey, headers);
        });
        ipcMain.handle("@shared/service-manager/luna-proxy/register-stream", async (event, src, cek, headers) => {
            assertIpcSender(event, ["main"]);
            return this.registerLunaStream(src, cek, headers);
        });
        ipcMain.handle("@shared/service-manager/get-service-hosts", (event) => {
            assertIpcSender(event, ["main"]);
            return { ...this.hosts };
        });
    }

    private validateStreamRegistration(src: unknown, key: unknown, headers: unknown) {
        assertUrl(src, ["https:", "http:"], 8192);
        assertString(key, "stream key", 16384);
        if (headers == null) {
            return;
        }
        assertIpcPayload(headers, 64 * 1024);
        assertPlainObject(headers, "stream headers");
        for (const [name, value] of Object.entries(headers)) {
            if (
                !/^[A-Za-z0-9-]{1,64}$/.test(name)
                || typeof value !== "string"
                || value.length > 8192
            ) {
                throw new Error("Stream header is not accepted");
            }
        }
    }
}

export default new ServiceManager();
