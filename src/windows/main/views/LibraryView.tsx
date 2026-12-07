import { useEffect, useState } from "react";
import { hostApi, normalizeHostError, type MediaTrack } from "@host/index";
import { appStore, trackKey, useAppStore } from "@/stores/app-store";

interface LibraryViewProps {
    mode: "favorites" | "playlist" | "history" | "local";
    playlistId?: string;
    onDeletedPlaylist?: () => void;
}

export default function LibraryView({ mode, playlistId, onDeletedPlaylist }: LibraryViewProps) {
    const store = useAppStore();
    const [tracks, setTracks] = useState<MediaTrack[]>([]);
    const [folderInput, setFolderInput] = useState("");
    const [scanning, setScanning] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const activePlaylistId = mode === "favorites" ? "favorites" : playlistId;
    const activePlaylist = store.playlists.find((p) => p.id === activePlaylistId);

    useEffect(() => {
        setError(null);
        if (mode === "favorites" || (mode === "playlist" && activePlaylistId)) {
            void hostApi
                .playlistsTracks(activePlaylistId ?? "favorites")
                .then(setTracks)
                .catch((err) => setError(normalizeHostError(err).message));
        } else if (mode === "history") {
            setTracks(store.history.map((h) => h.track));
        } else if (mode === "local") {
            setTracks(store.localTracks);
        }
    }, [mode, activePlaylistId, store.playlists, store.history, store.localTracks]);

    const handleAddLocalFolder = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!folderInput.trim()) return;
        setError(null);
        try {
            await hostApi.localFoldersAdd(folderInput.trim());
            setFolderInput("");
            await appStore.refreshLibrary();
        } catch (err) {
            setError(normalizeHostError(err).message);
        }
    };

    const handleScanLocal = async () => {
        setScanning(true);
        setError(null);
        try {
            await hostApi.localTracksScan();
            await appStore.refreshLibrary();
        } catch (err) {
            setError(normalizeHostError(err).message);
        } finally {
            setScanning(false);
        }
    };

    const title =
        mode === "favorites"
            ? "我喜欢"
            : mode === "history"
                ? "最近播放"
                : mode === "local"
                    ? "本地音乐"
                    : (activePlaylist?.title ?? "歌单");

    return (
        <section className="baka-view">
            <header className="baka-view__header">
                <div>
                    <h1>{title}</h1>
                    <p className="baka-muted">共 {tracks.length} 首曲目 · Rust SQLite (WAL) 持久化</p>
                </div>
                <div className="baka-row-actions">
                    <button
                        type="button"
                        className="baka-primary-btn"
                        disabled={tracks.length === 0}
                        onClick={() => tracks[0] && void appStore.playTrack(tracks[0], tracks)}
                    >
                        ▶ 播放全部
                    </button>
                    {mode === "history" ? (
                        <button
                            type="button"
                            className="baka-ghost-btn"
                            onClick={() => void hostApi.historyClear().then(() => appStore.refreshLibrary())}
                        >
                            清空历史
                        </button>
                    ) : null}
                    {mode === "playlist" && activePlaylistId && activePlaylistId !== "favorites" ? (
                        <button
                            type="button"
                            className="baka-danger-btn"
                            onClick={() =>
                                void hostApi.playlistsDelete(activePlaylistId).then(async () => {
                                    await appStore.refreshLibrary();
                                    onDeletedPlaylist?.();
                                })
                            }
                        >
                            删除歌单
                        </button>
                    ) : null}
                </div>
            </header>

            {mode === "local" ? (
                <div className="baka-panel">
                    <form className="baka-inline-form" onSubmit={handleAddLocalFolder}>
                        <input
                            type="text"
                            placeholder="输入本地音乐文件夹绝对路径（例如 D:\Music）"
                            value={folderInput}
                            onChange={(e) => setFolderInput(e.target.value)}
                        />
                        <button type="submit" className="baka-ghost-btn">
                            添加目录
                        </button>
                        <button
                            type="button"
                            className="baka-primary-btn"
                            disabled={scanning || store.localFolders.length === 0}
                            onClick={() => void handleScanLocal()}
                        >
                            {scanning ? "扫描中..." : "立即扫描"}
                        </button>
                    </form>
                    {store.localFolders.length > 0 ? (
                        <div className="baka-folder-list">
                            {store.localFolders.map((dir) => (
                                <span key={dir} className="baka-pill">
                                    {dir}
                                    <button
                                        type="button"
                                        className="baka-pill__remove"
                                        onClick={() =>
                                            void hostApi.localFoldersRemove(dir).then(() => appStore.refreshLibrary())
                                        }
                                    >
                                        ×
                                    </button>
                                </span>
                            ))}
                        </div>
                    ) : null}
                </div>
            ) : null}

            {error ? (
                <div className="baka-error-card" role="alert">
                    <p>{error}</p>
                </div>
            ) : null}

            {tracks.length === 0 ? (
                <div className="baka-empty-card">
                    <p>列表为空。</p>
                </div>
            ) : (
                <div className="baka-track-table">
                    {tracks.map((track, idx) => (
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
                            {activePlaylistId ? (
                                <button
                                    type="button"
                                    className="baka-ghost-btn"
                                    onClick={() =>
                                        void hostApi
                                            .playlistsRemoveTrack(activePlaylistId, track.platform, track.id)
                                            .then(() => appStore.refreshLibrary())
                                    }
                                >
                                    移除
                                </button>
                            ) : null}
                        </div>
                    ))}
                </div>
            )}
        </section>
    );
}
