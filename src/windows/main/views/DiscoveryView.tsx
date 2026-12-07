import { useCallback, useEffect, useMemo, useState } from "react";
import { hostApi, normalizeHostError, type MediaCollection } from "@host/index";
import { useAppStore } from "@/stores/app-store";
import type { NavRoute } from "../components/Sidebar";

interface DiscoveryViewProps {
    onOpenCollection: (route: Extract<NavRoute, { page: "collection" }>) => void;
    onGoPlugins: () => void;
}

export default function DiscoveryView({ onOpenCollection, onGoPlugins }: DiscoveryViewProps) {
    const store = useAppStore();
    const [tab, setTab] = useState<"charts" | "playlists">("charts");
    const [selectedPluginId, setSelectedPluginId] = useState<string>("");
    const [items, setItems] = useState<MediaCollection[]>([]);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const capability = tab === "charts" ? "discovery.charts" : "discovery.playlists";
    const providers = useMemo(
        () =>
            store.loadedPlugins.filter(
                (p) => p.manifest.kind === "provider" && p.manifest.capabilities.includes(capability),
            ),
        [store.loadedPlugins, capability],
    );
    const activePlugin = providers.find((p) => p.id === selectedPluginId) ?? providers[0] ?? null;

    const loadDiscovery = useCallback(async () => {
        if (!activePlugin) {
            setItems([]);
            return;
        }
        setLoading(true);
        setError(null);
        try {
            const page = await hostApi.pluginsInvoke<{ items: MediaCollection[] }>(
                activePlugin.id,
                capability,
                tab === "playlists"
                    ? { tag: { id: "", title: "推荐" }, cursor: null, limit: 30 }
                    : { cursor: null, limit: 30 },
            );
            setItems(
                (page.items ?? []).map((item) => ({
                    ...item,
                    platform: activePlugin.id,
                })),
            );
        } catch (err) {
            setError(normalizeHostError(err).message);
            setItems([]);
        } finally {
            setLoading(false);
        }
    }, [activePlugin, capability, tab]);

    useEffect(() => {
        void loadDiscovery();
    }, [loadDiscovery]);

    return (
        <section className="baka-view">
            <header className="baka-view__header">
                <div>
                    <h1>发现与榜单</h1>
                    <p className="baka-muted">聚合已安装 V2 音乐源的排行榜与推荐歌单</p>
                </div>
                <div className="baka-tabs">
                    <button type="button" className={tab === "charts" ? "is-active" : ""} onClick={() => setTab("charts")}>
                        排行榜
                    </button>
                    <button type="button" className={tab === "playlists" ? "is-active" : ""} onClick={() => setTab("playlists")}>
                        推荐歌单
                    </button>
                </div>
            </header>

            {providers.length === 0 ? (
                <div className="baka-empty-card">
                    <h3>尚未安装可用的在线音乐源插件</h3>
                    <p>导入 `baka-plugins` V2 订阅地址后，这里会自动展示各平台榜单与推荐歌单。</p>
                    <button type="button" className="baka-primary-btn" onClick={onGoPlugins}>
                        前往安装插件
                    </button>
                </div>
            ) : (
                <>
                    <div className="baka-provider-bar">
                        {providers.map((p) => (
                            <button
                                key={p.id}
                                type="button"
                                className={`baka-pill ${activePlugin?.id === p.id ? "is-active" : ""}`}
                                onClick={() => setSelectedPluginId(p.id)}
                            >
                                {p.manifest.name}
                            </button>
                        ))}
                    </div>

                    {error ? (
                        <div className="baka-error-card" role="alert">
                            <div>
                                <strong>加载失败</strong>
                                <p>{error}</p>
                            </div>
                            <button type="button" className="baka-ghost-btn" onClick={() => void loadDiscovery()}>
                                重试
                            </button>
                        </div>
                    ) : null}

                    {loading ? (
                        <p className="baka-muted">正在加载...</p>
                    ) : (
                        <div className="baka-card-grid">
                            {items.map((item, idx) => {
                                const title = item.title ?? item.name ?? "未命名";
                                const cover = item.artwork ?? item.avatar;
                                return (
                                    <button
                                        key={`${String(item.id)}-${idx}`}
                                        type="button"
                                        className="baka-media-card"
                                        onClick={() =>
                                            activePlugin &&
                                            onOpenCollection({
                                                page: "collection",
                                                pluginId: activePlugin.id,
                                                kind: tab === "charts" ? "chart" : "sheet",
                                                entity: {
                                                    ...item,
                                                    type: tab === "charts" ? "chart" : "sheet",
                                                    platform: activePlugin.id,
                                                },
                                            })
                                        }
                                    >
                                        <div className="baka-media-card__cover">
                                            {cover ? <img src={cover} alt={title} loading="lazy" /> : <span>♪</span>}
                                        </div>
                                        <strong className="truncate">{title}</strong>
                                        <span className="truncate">{item.description ?? item.artist ?? ""}</span>
                                    </button>
                                );
                            })}
                        </div>
                    )}
                </>
            )}
        </section>
    );
}
