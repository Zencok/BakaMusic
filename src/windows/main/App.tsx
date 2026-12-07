import { useEffect, useState } from "react";
import { hostApi } from "@host/index";
import { appStore, trackKey, useAppStore } from "@/stores/app-store";
import Sidebar, { type NavRoute } from "./components/Sidebar";
import PlayerBar from "./components/PlayerBar";
import ImmersiveLyrics from "./components/ImmersiveLyrics";
import SearchView from "./views/SearchView";
import DiscoveryView from "./views/DiscoveryView";
import CollectionView from "./views/CollectionView";
import LibraryView from "./views/LibraryView";
import PluginsView from "./views/PluginsView";
import SettingsView from "./views/SettingsView";

export default function App() {
    const store = useAppStore();
    const [route, setRoute] = useState<NavRoute>({ page: "search" });
    const [previousRoute, setPreviousRoute] = useState<NavRoute>({ page: "search" });
    const [headerQuery, setHeaderQuery] = useState("");
    const [searchSeed, setSearchSeed] = useState("");

    useEffect(() => {
        void appStore.bootstrap();
    }, []);

    const navigate = (next: NavRoute) => {
        if (next.page === "collection") {
            setPreviousRoute(route);
        }
        setRoute(next);
    };

    const handleQuickSearch = (e: React.FormEvent) => {
        e.preventDefault();
        if (!headerQuery.trim()) return;
        setSearchSeed(headerQuery.trim());
        setRoute({ page: "search" });
    };

    const handleCreatePlaylist = () => {
        const title = window.prompt("输入新歌单名称");
        if (!title || !title.trim()) return;
        void hostApi.playlistsCreate(title.trim()).then(async (pl) => {
            await appStore.refreshLibrary();
            setRoute({ page: "playlist", playlistId: pl.id });
        });
    };

    return (
        <div className="baka-app">
            <div className="baka-workspace">
                <Sidebar
                    route={route}
                    playlists={store.playlists}
                    pluginCount={store.loadedPlugins.length}
                    onNavigate={navigate}
                    onCreatePlaylist={handleCreatePlaylist}
                />

                <div className="baka-main-column">
                    <header className="baka-topbar">
                        <form className="baka-topbar__search" onSubmit={handleQuickSearch}>
                            <input
                                type="search"
                                placeholder="快速搜索歌曲、专辑、歌手、歌单..."
                                value={headerQuery}
                                onChange={(e) => setHeaderQuery(e.target.value)}
                            />
                        </form>
                        <div className="baka-topbar__status">
                            <span className="baka-badge">
                                {store.capabilities?.engine === "libmpv"
                                    ? "libmpv WASAPI"
                                    : store.capabilities?.engine ?? "init"}
                            </span>
                            <span className="baka-badge">
                                {store.loadedPlugins.length} 插件
                            </span>
                        </div>
                    </header>

                    {store.playbackError ? (
                        <div className="baka-banner-error" role="alert">
                            <span>{store.playbackError}</span>
                        </div>
                    ) : null}

                    <main className="baka-content">
                        {route.page === "search" ? (
                            <SearchView
                                initialQuery={searchSeed}
                                onOpenCollection={(col) => navigate(col)}
                                onGoPlugins={() => navigate({ page: "plugins" })}
                            />
                        ) : route.page === "discovery" ? (
                            <DiscoveryView
                                onOpenCollection={(col) => navigate(col)}
                                onGoPlugins={() => navigate({ page: "plugins" })}
                            />
                        ) : route.page === "collection" ? (
                            <CollectionView
                                pluginId={route.pluginId}
                                kind={route.kind}
                                entity={route.entity}
                                onBack={() => setRoute(previousRoute)}
                            />
                        ) : route.page === "favorites" ? (
                            <LibraryView mode="favorites" />
                        ) : route.page === "playlist" ? (
                            <LibraryView
                                mode="playlist"
                                playlistId={route.playlistId}
                                onDeletedPlaylist={() => setRoute({ page: "favorites" })}
                            />
                        ) : route.page === "history" ? (
                            <LibraryView mode="history" />
                        ) : route.page === "local" ? (
                            <LibraryView mode="local" />
                        ) : route.page === "plugins" ? (
                            <PluginsView />
                        ) : (
                            <SettingsView />
                        )}
                    </main>
                </div>

                {store.queueDrawerOpen ? (
                    <aside className="baka-queue-drawer" aria-label="当前播放队列">
                        <div className="baka-queue-drawer__header">
                            <strong>播放队列 ({store.queue.length})</strong>
                            <button type="button" className="baka-ghost-btn" onClick={() => appStore.clearQueue()}>
                                清空
                            </button>
                        </div>
                        <div className="baka-queue-drawer__list">
                            {store.queue.map((track, idx) => (
                                <button
                                    key={`${trackKey(track)}-${idx}`}
                                    type="button"
                                    className={`baka-queue-item ${idx === store.currentIndex ? "is-active" : ""}`}
                                    onClick={() => void appStore.playTrack(track, store.queue)}
                                >
                                    <strong className="truncate">{track.title}</strong>
                                    <span className="truncate">{track.artist ?? "未知歌手"}</span>
                                </button>
                            ))}
                        </div>
                    </aside>
                ) : null}
            </div>

            <PlayerBar />
            <ImmersiveLyrics />
        </div>
    );
}
