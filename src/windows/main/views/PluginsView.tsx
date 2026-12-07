import { useState } from "react";
import { hostApi, normalizeHostError } from "@host/index";
import { appStore, useAppStore } from "@/stores/app-store";

export default function PluginsView() {
    const store = useAppStore();
    const [remoteUrl, setRemoteUrl] = useState("");
    const [rawScript, setRawScript] = useState("");
    const [importKind, setImportKind] = useState<"auto" | "v2" | "lx">("auto");
    const [busy, setBusy] = useState(false);
    const [notice, setNotice] = useState<string | null>(null);
    const [error, setError] = useState<string | null>(null);

    const resolvers = store.installedPlugins.filter((p) => p.manifest.kind === "resolver" && p.enabled);

    const handleInstallRemote = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!remoteUrl.trim()) return;
        setBusy(true);
        setError(null);
        setNotice(null);
        try {
            const installed = await hostApi.pluginsInstallRemote(remoteUrl.trim(), importKind);
            await appStore.refreshPlugins();
            setRemoteUrl("");
            setNotice(`成功安装 ${installed.length} 个插件`);
        } catch (err) {
            setError(normalizeHostError(err).message);
        } finally {
            setBusy(false);
        }
    };

    const handleInstallRaw = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!rawScript.trim()) return;
        setBusy(true);
        setError(null);
        setNotice(null);
        try {
            const desc = await hostApi.pluginsInstall({ code: rawScript, kind: importKind });
            await appStore.refreshPlugins();
            setRawScript("");
            setNotice(`已安装 ${desc.manifest.name} (${desc.id})`);
        } catch (err) {
            setError(normalizeHostError(err).message);
        } finally {
            setBusy(false);
        }
    };

    return (
        <section className="baka-view">
            <header className="baka-view__header">
                <div>
                    <h1>插件管理</h1>
                    <p className="baka-muted">内置 Rust QuickJS V2 沙箱，支持 V2 订阅 JSON、单文件插件与 LX 音源自动转换</p>
                </div>
            </header>

            <div className="baka-panel">
                <h3>从链接 / V2 订阅导入</h3>
                <form className="baka-inline-form" onSubmit={handleInstallRemote}>
                    <input
                        type="url"
                        placeholder="粘贴 V2 订阅地址（如 .../api/v2/subscription.json）或插件 JS 链接"
                        value={remoteUrl}
                        onChange={(e) => setRemoteUrl(e.target.value)}
                    />
                    <select
                        value={importKind}
                        onChange={(e) => setImportKind(e.target.value as "auto" | "v2" | "lx")}
                        aria-label="插件格式"
                    >
                        <option value="auto">自动识别</option>
                        <option value="v2">V2 插件</option>
                        <option value="lx">LX 音源脚本</option>
                    </select>
                    <button type="submit" className="baka-primary-btn" disabled={busy}>
                        {busy ? "导入中..." : "安装"}
                    </button>
                </form>

                <details className="baka-details">
                    <summary>粘贴本地插件脚本源码安装</summary>
                    <form className="baka-stack-form" onSubmit={handleInstallRaw}>
                        <textarea
                            rows={5}
                            placeholder="粘贴 // @baka-provider 2 或 LX 音源脚本源码..."
                            value={rawScript}
                            onChange={(e) => setRawScript(e.target.value)}
                        />
                        <button type="submit" className="baka-ghost-btn" disabled={busy}>
                            解析并安装脚本
                        </button>
                    </form>
                </details>
            </div>

            {notice ? <div className="baka-notice-card">{notice}</div> : null}
            {error ? (
                <div className="baka-error-card" role="alert">
                    <p>{error}</p>
                </div>
            ) : null}

            <div className="baka-plugin-list">
                {store.installedPlugins.length === 0 ? (
                    <div className="baka-empty-card">
                        <p>当前尚未安装任何插件。</p>
                    </div>
                ) : (
                    store.installedPlugins.map((plugin) => {
                        const binding = store.bindings.find((b) => b.providerId === plugin.id)?.resolverId ?? "";
                        const compatibleResolvers = resolvers.filter(
                            (r) =>
                                plugin.manifest.sourceId &&
                                r.manifest.sources?.includes(plugin.manifest.sourceId),
                        );

                        return (
                            <article key={plugin.id} className="baka-plugin-card">
                                <div className="baka-plugin-card__info">
                                    <div className="baka-plugin-card__title">
                                        <strong>{plugin.manifest.name}</strong>
                                        <span className="baka-badge">{plugin.manifest.kind}</span>
                                        <span className="baka-badge">v{plugin.manifest.version}</span>
                                    </div>
                                    <p className="baka-muted">
                                        ID: {plugin.id} · 作者: {plugin.manifest.author}
                                        {plugin.manifest.supportedSearchType
                                            ? ` · 搜索: ${plugin.manifest.supportedSearchType.join("/")}`
                                            : ""}
                                    </p>
                                </div>

                                <div className="baka-plugin-card__actions">
                                    {plugin.manifest.kind === "provider" && compatibleResolvers.length > 0 ? (
                                        <select
                                            aria-label={`为 ${plugin.manifest.name} 选择音源解析器`}
                                            value={binding}
                                            onChange={(e) =>
                                                void hostApi
                                                    .pluginsSetBinding(plugin.id, e.target.value || null)
                                                    .then(() => appStore.refreshPlugins())
                                            }
                                        >
                                            <option value="">内置播放解析</option>
                                            {compatibleResolvers.map((res) => (
                                                <option key={res.id} value={res.id}>
                                                    绑定: {res.manifest.name}
                                                </option>
                                            ))}
                                        </select>
                                    ) : null}

                                    <button
                                        type="button"
                                        className="baka-ghost-btn"
                                        onClick={() =>
                                            void hostApi
                                                .pluginsSetEnabled(plugin.id, !plugin.enabled)
                                                .then(() => appStore.refreshPlugins())
                                        }
                                    >
                                        {plugin.enabled ? "已启用" : "已停用"}
                                    </button>
                                    <button
                                        type="button"
                                        className="baka-danger-btn"
                                        onClick={() =>
                                            void hostApi
                                                .pluginsUninstall(plugin.id)
                                                .then(() => appStore.refreshPlugins())
                                        }
                                    >
                                        卸载
                                    </button>
                                </div>
                            </article>
                        );
                    })
                )}
            </div>
        </section>
    );
}
