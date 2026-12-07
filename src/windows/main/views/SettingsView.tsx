import { useState } from "react";
import { hostApi, normalizeHostError, type BackupDocument } from "@host/index";
import { appStore, QUALITY_ORDER, useAppStore } from "@/stores/app-store";

export default function SettingsView() {
    const store = useAppStore();
    const [proxyUrl, setProxyUrl] = useState(String(store.config["network.proxy.url"] ?? ""));
    const [proxyEnabled, setProxyEnabled] = useState(Boolean(store.config["network.proxy.enabled"]));
    const [backupText, setBackupText] = useState("");
    const [status, setStatus] = useState<string | null>(null);
    const [error, setError] = useState<string | null>(null);

    const outputDevice = String(store.config["playMusic.outputDevice"] ?? "auto");
    const wasapiExclusive = Boolean(store.config["playMusic.wasapiExclusive"]);

    const handleSaveProxy = async (e: React.FormEvent) => {
        e.preventDefault();
        setError(null);
        try {
            await appStore.setConfig("network.proxy.enabled", proxyEnabled);
            await appStore.setConfig("network.proxy.url", proxyUrl.trim());
            setStatus("代理设置已保存（新加载或重启的插件将生效）");
        } catch (err) {
            setError(normalizeHostError(err).message);
        }
    };

    const handleExportBackup = async () => {
        setError(null);
        try {
            const doc = await hostApi.backupExport();
            setBackupText(JSON.stringify(doc, null, 2));
            setStatus(`已导出备份 v${doc.version}（${doc.playlists.length} 个歌单）`);
        } catch (err) {
            setError(normalizeHostError(err).message);
        }
    };

    const handleImportBackup = async () => {
        setError(null);
        try {
            const parsed = JSON.parse(backupText) as BackupDocument;
            const summary = await hostApi.backupImport(parsed);
            await appStore.refreshLibrary();
            setStatus(`恢复完成：${summary.playlists} 个歌单，新增 ${summary.tracks} 首曲目`);
        } catch (err) {
            setError(normalizeHostError(err).message);
        }
    };

    return (
        <section className="baka-view">
            <header className="baka-view__header">
                <div>
                    <h1>设置与备份</h1>
                    <p className="baka-muted">
                        音频引擎：{store.capabilities?.engine ?? "unknown"}{" "}
                        {store.capabilities?.version ? `(${store.capabilities.version})` : ""}
                    </p>
                </div>
            </header>

            {status ? <div className="baka-notice-card">{status}</div> : null}
            {error ? (
                <div className="baka-error-card" role="alert">
                    <p>{error}</p>
                </div>
            ) : null}

            <div className="baka-settings-grid">
                <section className="baka-panel">
                    <h3>音频输出与播放</h3>
                    <label className="baka-field">
                        <span>默认首选音质</span>
                        <select
                            value={store.preferredQuality}
                            onChange={(e) => void appStore.setConfig("playMusic.preferredQuality", e.target.value)}
                        >
                            {QUALITY_ORDER.map((q) => (
                                <option key={q} value={q}>
                                    {q.toUpperCase()}
                                </option>
                            ))}
                        </select>
                    </label>

                    <label className="baka-field">
                        <span>音频输出设备</span>
                        <div className="baka-inline-form">
                            <select
                                value={outputDevice}
                                onChange={(e) => void appStore.setOutputDevice(e.target.value)}
                            >
                                {store.devices.map((dev) => (
                                    <option key={dev.id} value={dev.id}>
                                        {dev.description}
                                    </option>
                                ))}
                            </select>
                            <button type="button" className="baka-ghost-btn" onClick={() => void appStore.refreshDevices()}>
                                刷新
                            </button>
                        </div>
                    </label>

                    {store.capabilities?.supportsExclusive ? (
                        <label className="baka-checkbox">
                            <input
                                type="checkbox"
                                checked={wasapiExclusive}
                                onChange={(e) => void appStore.setAudioExclusive(e.target.checked)}
                            />
                            <span>启用 Windows WASAPI 独占模式</span>
                        </label>
                    ) : null}

                    <label className="baka-field">
                        <span>倍速 ({store.snapshot.speed.toFixed(2)}x)</span>
                        <input
                            type="range"
                            min={0.5}
                            max={2.0}
                            step={0.05}
                            value={store.snapshot.speed}
                            onChange={(e) => void appStore.setSpeed(Number(e.target.value))}
                        />
                    </label>

                    <label className="baka-field">
                        <span>升降调 ({store.snapshot.pitchSemitones} 半音)</span>
                        <input
                            type="range"
                            min={-6}
                            max={6}
                            step={1}
                            value={store.snapshot.pitchSemitones}
                            onChange={(e) => void appStore.setPitch(Number(e.target.value))}
                        />
                    </label>
                </section>

                <section className="baka-panel">
                    <h3>网络代理</h3>
                    <form className="baka-stack-form" onSubmit={handleSaveProxy}>
                        <label className="baka-checkbox">
                            <input
                                type="checkbox"
                                checked={proxyEnabled}
                                onChange={(e) => setProxyEnabled(e.target.checked)}
                            />
                            <span>启用插件 HTTP/HTTPS 代理</span>
                        </label>
                        <input
                            type="text"
                            placeholder="http://127.0.0.1:7890"
                            value={proxyUrl}
                            onChange={(e) => setProxyUrl(e.target.value)}
                        />
                        <button type="submit" className="baka-primary-btn">
                            保存网络设置
                        </button>
                    </form>
                </section>

                <section className="baka-panel">
                    <h3>备份与恢复（v3 · 兼容 BakaMusicFlutter）</h3>
                    <div className="baka-row-actions">
                        <button type="button" className="baka-primary-btn" onClick={() => void handleExportBackup()}>
                            导出 JSON 备份
                        </button>
                        <button
                            type="button"
                            className="baka-ghost-btn"
                            disabled={!backupText.trim()}
                            onClick={() => void handleImportBackup()}
                        >
                            从下方 JSON 恢复
                        </button>
                    </div>
                    <textarea
                        rows={8}
                        placeholder="点击「导出 JSON 备份」生成，或粘贴备份 JSON 后点击恢复..."
                        value={backupText}
                        onChange={(e) => setBackupText(e.target.value)}
                    />
                </section>
            </div>
        </section>
    );
}
