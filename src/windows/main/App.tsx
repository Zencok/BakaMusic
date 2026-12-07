import { useEffect, useState } from "react";
import {
    hostApi,
    normalizeHostError,
    type AppInfo,
    type PlaybackCapabilities,
    type PlaybackSnapshot,
    type PluginDescriptor,
} from "@host/index";

export default function App() {
    const [appInfo, setAppInfo] = useState<AppInfo | null>(null);
    const [capabilities, setCapabilities] = useState<PlaybackCapabilities | null>(null);
    const [snapshot, setSnapshot] = useState<PlaybackSnapshot | null>(null);
    const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
    const [errorMessage, setErrorMessage] = useState<string | null>(null);

    useEffect(() => {
        let active = true;
        Promise.all([
            hostApi.appInfo(),
            hostApi.playbackCapabilities(),
            hostApi.playbackSnapshot(),
            hostApi.pluginsList(),
        ])
            .then(([info, caps, snap, loadedPlugins]) => {
                if (!active) return;
                setAppInfo(info);
                setCapabilities(caps);
                setSnapshot(snap);
                setPlugins(loadedPlugins);
            })
            .catch((err) => {
                if (!active) return;
                setErrorMessage(normalizeHostError(err).message);
            });

        const unlistenPlugins = hostApi.onPluginsUpdated((next) => setPlugins(next));
        const unlistenPlayback = hostApi.onPlaybackSnapshot((next) => setSnapshot(next));

        return () => {
            active = false;
            void unlistenPlugins.then((fn) => fn());
            void unlistenPlayback.then((fn) => fn());
        };
    }, []);

    return (
        <main className="baka-shell">
            <header className="baka-shell__header">
                <div>
                    <p className="baka-shell__eyebrow">BakaMusic PC · Rust + Tauri v2</p>
                    <h1>{appInfo ? `${appInfo.name} ${appInfo.version}` : "BakaMusic"}</h1>
                </div>
                <div className="baka-shell__actions">
                    <button type="button" onClick={() => void hostApi.windowToggle("lyrics")}>
                        切换桌面歌词
                    </button>
                    <button type="button" onClick={() => void hostApi.windowToggle("minimode")}>
                        切换迷你模式
                    </button>
                </div>
            </header>

            {errorMessage ? (
                <section className="baka-shell__alert" role="alert">
                    <strong>宿主通信异常：</strong>
                    <span>{errorMessage}</span>
                </section>
            ) : null}

            <section className="baka-shell__grid">
                <article className="baka-shell__card">
                    <h2>运行时信息</h2>
                    <dl>
                        <dt>平台</dt>
                        <dd>{appInfo ? `${appInfo.platform} (${appInfo.arch})` : "-"}</dd>
                        <dt>插件引擎</dt>
                        <dd>{appInfo?.runtime ?? "-"}</dd>
                        <dt>当前窗口</dt>
                        <dd>{appInfo?.windowLabel ?? "main"}</dd>
                    </dl>
                </article>

                <article className="baka-shell__card">
                    <h2>播放引擎</h2>
                    <dl>
                        <dt>后端</dt>
                        <dd>{capabilities?.engine ?? "-"}</dd>
                        <dt>状态</dt>
                        <dd>{snapshot?.state ?? "none"}</dd>
                        <dt>世代号</dt>
                        <dd>{snapshot?.generation ?? 0}</dd>
                    </dl>
                </article>

                <article className="baka-shell__card">
                    <h2>已加载 V2 插件</h2>
                    <p className="baka-shell__metric">{plugins.length}</p>
                    {plugins.length > 0 ? (
                        <ul>
                            {plugins.map((plugin) => (
                                <li key={plugin.id}>
                                    {plugin.manifest.name} ({plugin.id})
                                </li>
                            ))}
                        </ul>
                    ) : (
                        <p className="baka-shell__muted">尚未安装 V2 插件</p>
                    )}
                </article>
            </section>
        </main>
    );
}
