import type { StoredPlaylist } from "@host/index";

export type NavRoute =
    | { page: "search" }
    | { page: "discovery" }
    | { page: "favorites" }
    | { page: "playlist"; playlistId: string }
    | { page: "local" }
    | { page: "history" }
    | { page: "plugins" }
    | { page: "settings" }
    | { page: "collection"; pluginId: string; kind: "album" | "artist" | "sheet" | "chart"; entity: Record<string, unknown> };

interface SidebarProps {
    route: NavRoute;
    playlists: StoredPlaylist[];
    pluginCount: number;
    onNavigate: (route: NavRoute) => void;
    onCreatePlaylist: () => void;
}

export default function Sidebar({
    route,
    playlists,
    pluginCount,
    onNavigate,
    onCreatePlaylist,
}: SidebarProps) {
    const customPlaylists = playlists.filter((p) => p.id !== "favorites");
    const favorites = playlists.find((p) => p.id === "favorites");

    return (
        <aside className="baka-sidebar" aria-label="主导航">
            <div className="baka-sidebar__brand">
                <span className="baka-sidebar__logo">B</span>
                <div>
                    <strong>BakaMusic</strong>
                    <small>PC · Rust + Tauri</small>
                </div>
            </div>

            <nav className="baka-sidebar__group">
                <p className="baka-sidebar__label">在线音乐</p>
                <button
                    type="button"
                    className={route.page === "discovery" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "discovery" })}
                >
                    发现与榜单
                </button>
                <button
                    type="button"
                    className={route.page === "search" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "search" })}
                >
                    多源搜索
                </button>
            </nav>

            <nav className="baka-sidebar__group">
                <p className="baka-sidebar__label">我的音乐库</p>
                <button
                    type="button"
                    className={route.page === "favorites" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "favorites" })}
                >
                    <span>我喜欢</span>
                    <span className="baka-badge">{favorites?.trackCount ?? 0}</span>
                </button>
                <button
                    type="button"
                    className={route.page === "local" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "local" })}
                >
                    本地音乐
                </button>
                <button
                    type="button"
                    className={route.page === "history" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "history" })}
                >
                    最近播放
                </button>
            </nav>

            <nav className="baka-sidebar__group baka-sidebar__playlists">
                <div className="baka-sidebar__group-header">
                    <p className="baka-sidebar__label">自建歌单</p>
                    <button type="button" className="baka-icon-btn" onClick={onCreatePlaylist} title="新建歌单">
                        +
                    </button>
                </div>
                {customPlaylists.length === 0 ? (
                    <p className="baka-sidebar__empty">点击 + 创建歌单</p>
                ) : (
                    customPlaylists.map((pl) => (
                        <button
                            key={pl.id}
                            type="button"
                            className={route.page === "playlist" && route.playlistId === pl.id ? "is-active" : ""}
                            onClick={() => onNavigate({ page: "playlist", playlistId: pl.id })}
                        >
                            <span className="truncate">{pl.title}</span>
                            <span className="baka-badge">{pl.trackCount}</span>
                        </button>
                    ))
                )}
            </nav>

            <nav className="baka-sidebar__group baka-sidebar__footer">
                <button
                    type="button"
                    className={route.page === "plugins" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "plugins" })}
                >
                    <span>插件管理</span>
                    <span className="baka-badge">{pluginCount}</span>
                </button>
                <button
                    type="button"
                    className={route.page === "settings" ? "is-active" : ""}
                    onClick={() => onNavigate({ page: "settings" })}
                >
                    设置与备份
                </button>
            </nav>
        </aside>
    );
}
