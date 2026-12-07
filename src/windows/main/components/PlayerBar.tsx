import { hostApi } from "@host/index";
import { appStore, trackKey, useAppStore } from "@/stores/app-store";

function formatTime(sec: number): string {
    if (!Number.isFinite(sec) || sec <= 0) return "00:00";
    const total = Math.floor(sec);
    const m = Math.floor(total / 60);
    const s = total % 60;
    return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export default function PlayerBar() {
    const store = useAppStore();
    const currentTrack = store.queue[store.currentIndex] ?? null;
    const isPlaying = store.snapshot.state === "playing";
    const isFavorite = currentTrack ? store.favoriteKeys.has(trackKey(currentTrack)) : false;
    const duration = store.snapshot.duration > 0 ? store.snapshot.duration : (currentTrack?.duration ?? 0);

    const modeLabel =
        store.playMode === "single" ? "单曲" : store.playMode === "shuffle" ? "随机" : "列表";

    return (
        <footer className="baka-player-bar" aria-label="播放控制栏">
            <div className="baka-player-bar__track">
                <button
                    type="button"
                    className="baka-player-bar__cover-btn"
                    onClick={() => appStore.setImmersiveOpen(!store.immersiveOpen)}
                    title="展开沉浸式歌词页"
                >
                    {currentTrack?.artwork ? (
                        <img src={currentTrack.artwork} alt={currentTrack.title} />
                    ) : (
                        <span className="baka-cover-placeholder">♪</span>
                    )}
                </button>
                <div className="baka-player-bar__meta">
                    <strong className="truncate">
                        {currentTrack?.title ?? "未在播放"}
                    </strong>
                    <span className="truncate">
                        {store.resolving
                            ? "正在解析音源..."
                            : currentTrack
                                ? `${currentTrack.artist ?? "未知歌手"}${store.activeQuality ? ` · ${store.activeQuality.toUpperCase()}` : ""}`
                                : `${store.capabilities?.engine ?? "stub"} 引擎就绪`}
                    </span>
                </div>
                {currentTrack ? (
                    <button
                        type="button"
                        className={`baka-ghost-btn ${isFavorite ? "is-accent" : ""}`}
                        onClick={() => void appStore.toggleFavorite(currentTrack)}
                        title={isFavorite ? "取消喜欢" : "添加到我喜欢"}
                    >
                        {isFavorite ? "♥" : "♡"}
                    </button>
                ) : null}
            </div>

            <div className="baka-player-bar__center">
                <div className="baka-player-bar__controls">
                    <button type="button" className="baka-ghost-btn" onClick={() => appStore.cyclePlayMode()} title="切换循环模式">
                        {modeLabel}
                    </button>
                    <button type="button" className="baka-ghost-btn" onClick={() => void appStore.playPrev()} title="上一曲">
                        ⏮
                    </button>
                    <button
                        type="button"
                        className="baka-play-btn"
                        disabled={!currentTrack || store.resolving}
                        onClick={() => void appStore.togglePlayPause()}
                        title={isPlaying ? "暂停" : "播放"}
                    >
                        {store.resolving ? "…" : isPlaying ? "⏸" : "▶"}
                    </button>
                    <button type="button" className="baka-ghost-btn" onClick={() => void appStore.playNext()} title="下一曲">
                        ⏭
                    </button>
                    <button
                        type="button"
                        className={`baka-ghost-btn ${store.immersiveOpen ? "is-accent" : ""}`}
                        onClick={() => appStore.setImmersiveOpen(!store.immersiveOpen)}
                        title="沉浸歌词页"
                    >
                        词
                    </button>
                </div>

                <div className="baka-player-bar__progress">
                    <span>{formatTime(store.snapshot.currentTime)}</span>
                    <input
                        type="range"
                        min={0}
                        max={duration > 0 ? duration : 100}
                        step={0.5}
                        value={Math.min(store.snapshot.currentTime, duration > 0 ? duration : 100)}
                        aria-label="播放进度"
                        disabled={!currentTrack || duration <= 0}
                        onChange={(e) => void appStore.seek(Number(e.target.value))}
                    />
                    <span>{formatTime(duration)}</span>
                </div>
            </div>

            <div className="baka-player-bar__right">
                <input
                    type="range"
                    className="baka-volume-slider"
                    min={0}
                    max={1}
                    step={0.02}
                    value={store.snapshot.volume}
                    aria-label="音量"
                    onChange={(e) => void appStore.setVolume(Number(e.target.value))}
                />
                <button
                    type="button"
                    className="baka-ghost-btn"
                    onClick={() => void hostApi.windowToggle("lyrics")}
                    title="桌面歌词窗口"
                >
                    桌词
                </button>
                <button
                    type="button"
                    className="baka-ghost-btn"
                    onClick={() => void hostApi.windowToggle("minimode")}
                    title="迷你模式"
                >
                    迷你
                </button>
                <button
                    type="button"
                    className={`baka-ghost-btn ${store.queueDrawerOpen ? "is-accent" : ""}`}
                    onClick={() => appStore.setQueueDrawerOpen(!store.queueDrawerOpen)}
                    title="播放队列"
                >
                    队列 ({store.queue.length})
                </button>
            </div>
        </footer>
    );
}
