import { useCallback, useEffect, useState } from "react";
import { hostApi, normalizeHostError, type MediaCollection, type MediaTrack } from "@host/index";
import { appStore, trackKey, useAppStore } from "@/stores/app-store";

interface CollectionViewProps {
    pluginId: string;
    kind: "album" | "artist" | "sheet" | "chart";
    entity: Record<string, unknown>;
    onBack: () => void;
}

export default function CollectionView({ pluginId, kind, entity, onBack }: CollectionViewProps) {
    const store = useAppStore();
    const [detail, setDetail] = useState<MediaCollection>(entity as MediaCollection);
    const [tracks, setTracks] = useState<MediaTrack[]>([]);
    const [nextCursor, setNextCursor] = useState<string | null>(null);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const loadPage = useCallback(
        async (cursor: string | null, append: boolean) => {
            setLoading(true);
            setError(null);
            try {
                const target = { ...entity, type: kind, platform: pluginId };
                const page = await hostApi.pluginsInvoke<{
                    items: MediaTrack[];
                    nextCursor: string | null;
                    entity?: MediaCollection;
                }>(pluginId, "collections.members", {
                    entity: target,
                    kind: "music",
                    cursor,
                    limit: 50,
                });
                const normalized = (page.items ?? []).map((item) => ({
                    ...item,
                    platform: pluginId,
                }));
                if (page.entity) {
                    setDetail({ ...target, ...page.entity });
                }
                setTracks((prev) => (append ? [...prev, ...normalized] : normalized));
                setNextCursor(page.nextCursor ?? null);
            } catch (err) {
                setError(normalizeHostError(err).message);
            } finally {
                setLoading(false);
            }
        },
        [entity, kind, pluginId],
    );

    useEffect(() => {
        setDetail(entity as MediaCollection);
        void loadPage(null, false);
    }, [entity, loadPage]);

    const title = detail.title ?? detail.name ?? "合集详情";
    const cover = detail.artwork ?? detail.avatar;

    return (
        <section className="baka-view">
            <div className="baka-collection-hero">
                <button type="button" className="baka-ghost-btn" onClick={onBack}>
                    ← 返回
                </button>
                <div className="baka-collection-hero__content">
                    <div className="baka-collection-hero__cover">
                        {cover ? <img src={cover} alt={title} /> : <span>♪</span>}
                    </div>
                    <div>
                        <span className="baka-badge">{kind.toUpperCase()}</span>
                        <h1>{title}</h1>
                        <p className="baka-muted">
                            {detail.artist ?? ""}
                            {detail.description ? ` · ${detail.description}` : ""}
                        </p>
                        <div className="baka-row-actions">
                            <button
                                type="button"
                                className="baka-primary-btn"
                                disabled={tracks.length === 0}
                                onClick={() => tracks[0] && void appStore.playTrack(tracks[0], tracks)}
                            >
                                ▶ 播放全部 ({tracks.length})
                            </button>
                        </div>
                    </div>
                </div>
            </div>

            {error ? (
                <div className="baka-error-card" role="alert">
                    <div>
                        <strong>加载详情失败</strong>
                        <p>{error}</p>
                    </div>
                    <button type="button" className="baka-ghost-btn" onClick={() => void loadPage(null, false)}>
                        重试
                    </button>
                </div>
            ) : null}

            {loading && tracks.length === 0 ? (
                <p className="baka-muted">正在加载曲目列表...</p>
            ) : (
                <div className="baka-track-table">
                    {tracks.map((track, idx) => {
                        const fav = store.favoriteKeys.has(trackKey(track));
                        return (
                            <div key={`${trackKey(track)}-${idx}`} className="baka-track-row">
                                <span className="baka-track-row__idx">{idx + 1}</span>
                                <button
                                    type="button"
                                    className="baka-track-row__main"
                                    onClick={() => void appStore.playTrack(track, tracks)}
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
                                >
                                    {fav ? "♥" : "♡"}
                                </button>
                            </div>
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
                        onClick={() => void loadPage(nextCursor, true)}
                    >
                        {loading ? "加载中..." : "加载更多"}
                    </button>
                </div>
            ) : null}
        </section>
    );
}
