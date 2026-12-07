import { useCallback, useEffect, useMemo, useState } from "react";
import {
    hostApi,
    normalizeHostError,
    type MediaCollection,
    type MediaTrack,
    type SearchKind,
} from "@host/index";
import { appStore, getSearchableProviders, trackKey, useAppStore } from "@/stores/app-store";
import type { NavRoute } from "../components/Sidebar";

const SEARCH_TABS: Array<{ kind: SearchKind; label: string }> = [
    { kind: "music", label: "单曲" },
    { kind: "album", label: "专辑" },
    { kind: "artist", label: "歌手" },
    { kind: "sheet", label: "歌单" },
];

interface SearchViewProps {
    initialQuery: string;
    onOpenCollection: (route: Extract<NavRoute, { page: "collection" }>) => void;
    onGoPlugins: () => void;
}

export default function SearchView({ initialQuery, onOpenCollection, onGoPlugins }: SearchViewProps) {
    const store = useAppStore();
    const [queryInput, setQueryInput] = useState(initialQuery);
    const [activeQuery, setActiveQuery] = useState(initialQuery);
    const [kind, setKind] = useState<SearchKind>("music");
    const [selectedPluginId, setSelectedPluginId] = useState<string>("");

    const [items, setItems] = useState<Record<string, unknown>[]>([]);
    const [nextCursor, setNextCursor] = useState<string | null>(null);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<{ code: string; message: string } | null>(null);

    const providers = useMemo(
        () => getSearchableProviders(kind),
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [kind, store.loadedPlugins],
    );

    const activePlugin = useMemo(
        () => providers.find((p) => p.id === selectedPluginId) ?? providers[0] ?? null,
        [providers, selectedPluginId],
    );

    useEffect(() => {
        if (initialQuery && initialQuery !== activeQuery) {
            setQueryInput(initialQuery);
            setActiveQuery(initialQuery);
        }
    }, [initialQuery, activeQuery]);

    const runSearch = useCallback(
        async (cursor: string | null, append: boolean) => {
            if (!activePlugin || !activeQuery.trim()) {
                if (!append) {
                    setItems([]);
                    setNextCursor(null);
                    setError(null);
                }
                return;
            }
            setLoading(true);
            setError(null);
            try {
                const page = await hostApi.pluginsSearch<Record<string, unknown>>({
                    pluginId: activePlugin.id,
                    query: activeQuery.trim(),
                    kind,
                    cursor,
                    limit: 30,
                });
                const normalized = (page.items ?? []).map((item) => ({
                    ...item,
                    platform: activePlugin.id,
                }));
                setItems((prev) => (append ? [...prev, ...normalized] : normalized));
                setNextCursor(page.nextCursor ?? null);
            } catch (err) {
                setError(normalizeHostError(err));
                if (!append) {
                    setItems([]);
                    setNextCursor(null);
                }
            } finally {
                setLoading(false);
            }
        },
        [activePlugin, activeQuery, kind],
    );

    useEffect(() => {
        void runSearch(null, false);
    }, [runSearch]);

    const handleSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        setActiveQuery(queryInput.trim());
    };

    return (
        <section className="baka-view">
            <header className="baka-view__header">
                <div>
                    <h1>多源搜索</h1>
                    <p className="baka-muted">对齐移动端 V2 协议（默认分页 30，全分类直连 Rust QuickJS 沙箱）</p>
                </div>
                <form className="baka-search-form" onSubmit={handleSubmit}>
                    <input
                        type="search"
                        placeholder="输入歌名、专辑、歌手或歌单关键词..."
                        value={queryInput}
                        onChange={(e) => setQueryInput(e.target.value)}
                    />
                    <button type="submit" className="baka-primary-btn">
                        搜索
                    </button>
                </form>
            </header>

            <div className="baka-tabs" role="tablist" aria-label="搜索分类">
                {SEARCH_TABS.map((tab) => (
                    <button
                        key={tab.kind}
                        type="button"
                        role="tab"
                        aria-selected={kind === tab.kind}
                        className={kind === tab.kind ? "is-active" : ""}
                        onClick={() => setKind(tab.kind)}
                    >
                        {tab.label}
                    </button>
                ))}
            </div>

            {providers.length === 0 ? (
                <div className="baka-empty-card">
                    <h3>暂无支持「{SEARCH_TABS.find((t) => t.kind === kind)?.label}」搜索的 V2 插件</h3>
                    <p>前往插件管理导入新版 `baka-plugins` 订阅或本地插件脚本即可使用。</p>
                    <button type="button" className="baka-primary-btn" onClick={onGoPlugins}>
                        前往插件管理
                    </button>
                </div>
            ) : (
                <>
                    <div className="baka-provider-bar">
                        {providers.map((plugin) => (
                            <button
                                key={plugin.id}
                                type="button"
                                className={`baka-pill ${activePlugin?.id === plugin.id ? "is-active" : ""}`}
                                onClick={() => setSelectedPluginId(plugin.id)}
                            >
                                {plugin.manifest.name}
                            </button>
                        ))}
                    </div>

                    {error ? (
                        <div className="baka-error-card" role="alert">
                            <div>
                                <strong>搜索请求失败（{error.code}）</strong>
                                <p>{error.message}</p>
                            </div>
                            <button type="button" className="baka-ghost-btn" onClick={() => void runSearch(null, false)}>
                                重试
                            </button>
                        </div>
                    ) : null}

                    {!activeQuery ? (
                        <div className="baka-empty-card">
                            <p>输入关键词并按回车，即可在已安装的 V2 插件中检索单曲、专辑、歌手和歌单。</p>
                        </div>
                    ) : loading && items.length === 0 ? (
                        <p className="baka-muted">正在搜索 {activePlugin?.manifest.name}...</p>
                    ) : items.length === 0 && !error ? (
                        <div className="baka-empty-card">
                            <p>当前平台未返回匹配结果，可尝试切换其他平台标签。</p>
                        </div>
                    ) : kind === "music" ? (
                        <div className="baka-track-table">
                            {(items as MediaTrack[]).map((track, idx) => {
                                const fav = store.favoriteKeys.has(trackKey(track));
                                return (
                                    <div key={`${trackKey(track)}-${idx}`} className="baka-track-row">
                                        <span className="baka-track-row__idx">{idx + 1}</span>
                                        <button
                                            type="button"
                                            className="baka-track-row__main"
                                            onClick={() => void appStore.playTrack(track, items as MediaTrack[])}
                                        >
                                            <strong className="truncate">{track.title}</strong>
                                            <span className="truncate">
                                                {track.artist ?? "未知歌手"}
                                                {track.album ? ` · ${track.album}` : ""}
                                            </span>
                                        </button>
                                        <button
                                            type="button"
                                            className={`baka-ghost-btn ${fav ? "is-accent" : ""}`}
                                            onClick={() => void appStore.toggleFavorite(track)}
                                            title={fav ? "取消喜欢" : "喜欢"}
                                        >
                                            {fav ? "♥" : "♡"}
                                        </button>
                                    </div>
                                );
                            })}
                        </div>
                    ) : (
                        <div className="baka-card-grid">
                            {(items as MediaCollection[]).map((col, idx) => {
                                const title = col.title ?? col.name ?? "未命名";
                                const cover = col.artwork ?? col.avatar;
                                const sub =
                                    kind === "artist"
                                        ? (col.description ?? (col.worksNum ? `${col.worksNum} 首作品` : ""))
                                        : (col.artist ?? col.date ?? col.description ?? "");
                                return (
                                    <button
                                        key={`${String(col.id)}-${idx}`}
                                        type="button"
                                        className="baka-media-card"
                                        onClick={() =>
                                            activePlugin &&
                                            onOpenCollection({
                                                page: "collection",
                                                pluginId: activePlugin.id,
                                                kind: kind as "album" | "artist" | "sheet",
                                                entity: { ...col, type: kind, platform: activePlugin.id },
                                            })
                                        }
                                    >
                                        <div className="baka-media-card__cover">
                                            {cover ? <img src={cover} alt={title} loading="lazy" /> : <span>♪</span>}
                                        </div>
                                        <strong className="truncate">{title}</strong>
                                        <span className="truncate">{sub}</span>
                                    </button>
                                );
                            })}
                        </div>
                    )}

                    {nextCursor ? (
                        <div className="baka-load-more">
                            <button
                                type="button"
                                className="baka-ghost-btn"
                                disabled={loading}
                                onClick={() => void runSearch(nextCursor, true)}
                            >
                                {loading ? "加载中..." : "加载更多"}
                            </button>
                        </div>
                    ) : null}
                </>
            )}
        </section>
    );
}
