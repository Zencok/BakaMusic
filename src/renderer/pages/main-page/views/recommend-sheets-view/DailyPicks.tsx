import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import useAppConfig from "@/hooks/useAppConfig";
import PluginManager from "@shared/plugin-manager/renderer";
import { showPanel } from "@/renderer/components/Panel";
import SvgAsset from "@/renderer/components/SvgAsset";
import trackPlayer from "@renderer/core/track-player";
import getCompactArtworkSrc from "@/renderer/utils/get-compact-artwork-src";
import { dailySession, retainLeaving, type DailyResult } from "./daily";
import "./DailyPicks.scss";

type Provider = IPlugin.IPluginDelegate;
const filterKey = "dailyPicks.hideDisconnected";
const seen = new Set<string>();

export default function DailyPicks({ plugins, curated }: { plugins: Provider[]; curated: boolean }) {
    const { t, i18n } = useTranslation();
    const [hideDisconnected, setHideDisconnected] = useState(() => localStorage.getItem(filterKey) === "true");
    const [previous, setPrevious] = useState(plugins);
    const [expand] = useState(() => !plugins.some((plugin) => seen.has(plugin.id)));
    const grid = useRef<HTMLDivElement>(null);
    const positions = useRef(new Map<string, [number, number]>());
    const rows = retainLeaving(previous, plugins);
    const active = new Set(plugins.map((plugin) => plugin.id));
    const [today, setToday] = useState(() => new Date());
    useLayoutEffect(() => {
        const midnight = new Date(today);
        midnight.setHours(24, 0, 0, 0);
        const timer = window.setTimeout(() => setToday(new Date()), midnight.getTime() - Date.now());
        return () => window.clearTimeout(timer);
    }, [today]);

    useLayoutEffect(() => {
        for (const plugin of plugins) seen.add(plugin.id);
        for (const id of seen) if (!plugins.some((plugin) => plugin.id === id)) seen.delete(id);
        const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        if (!previous.some((plugin) => !plugins.includes(plugin)) || reduced) {
            setPrevious(plugins);
            return;
        }
        const timer = window.setTimeout(() => setPrevious(plugins), plugins.length ? 160 : 260);
        return () => window.clearTimeout(timer);
    }, [plugins, previous]);

    useLayoutEffect(() => {
        if (!grid.current) return;
        const next = new Map<string, [number, number]>();
        for (const node of grid.current.querySelectorAll<HTMLElement>("[data-daily-id]")) {
            const id = node.dataset.dailyId;
            if (!id) continue;
            const { offsetLeft: x, offsetTop: y } = node;
            const old = positions.current.get(id);
            if (old && (old[0] !== x || old[1] !== y) && !window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
                node.animate([{ transform: `translate(${old[0] - x}px, ${old[1] - y}px)` }, { transform: "none" }],
                    { duration: 220, easing: "ease-out" });
            }
            next.set(id, [x, y]);
        }
        positions.current = next;
    }, [plugins, previous]);

    if (!rows.length) return null;
    return (
        <section className="daily-picks" data-empty={!plugins.length} data-expand={expand}>
            <div>
                <h2>{t("discovery_pages.daily_title")}
                    <small>{today.toLocaleDateString(i18n.language, { month: "short", day: "numeric" })}</small>
                    <label className="daily-filter">
                        <input type="checkbox" checked={hideDisconnected} onChange={(event) => {
                            const checked = event.currentTarget.checked;
                            setHideDisconnected(checked);
                            localStorage.setItem(filterKey, String(checked));
                        }} />
                        {t("discovery_pages.daily_hide_disconnected")}
                    </label>
                </h2>
                <div className="daily-grid" ref={grid}>
                    {rows.map((plugin, index) => (
                        <DailyCard key={plugin.id} plugin={plugin} leaving={!active.has(plugin.id)} index={index}
                            hideDisconnected={hideDisconnected} />
                    ))}
                </div>
                {curated && <h2>{t("discovery_pages.daily_curated")}</h2>}
            </div>
        </section>
    );
}

interface CardProps {
    plugin: Provider;
    leaving: boolean;
    index: number;
    hideDisconnected: boolean;
}

function DailyCard({ plugin, leaving, index, hideDisconnected }: CardProps) {
    const { t } = useTranslation();
    const navigate = useNavigate();
    const variables = useAppConfig("private.pluginMeta")?.[plugin.id]?.userVariables;
    const [enter] = useState(() => !seen.has(plugin.id));
    const [attempt, retry] = useState(0);
    const [result, setResult] = useState<DailyResult>({ state: "loading" });
    const [playState, setPlayState] = useState<"idle" | "busy" | "failed">("idle");
    const generation = useRef(0);
    const [broken, setBroken] = useState(false);
    const revision = useSyncExternalStore(PluginManager.onPluginsChanged, PluginManager.getRegistryRevision);
    const lastAttempt = useRef(0);

    useLayoutEffect(() => {
        if (leaving) return;
        const request = ++generation.current;
        let timer: number;
        setPlayState("idle");
        setBroken(false);
        const session = dailySession(plugin.id, revision,
            () => PluginManager.invoke(plugin, "discovery.daily", { cursor: null, limit: 100 }),
            attempt !== lastAttempt.current);
        lastAttempt.current = attempt;

        function applyResult() {
            if (request !== generation.current) return;
            setResult(session.result);
            if (!session.pending && (session.result.refreshAt || session.result.state === "updating")) {
                const delay = Math.min(2147483647, Math.max(1000, session.expires - Date.now()));
                timer = window.setTimeout(() => retry((n) => n + 1), delay);
            }
        }

        // Restore the complete row before paint, even when the filter is active.
        applyResult();
        void session.pending?.then(applyResult);
        return () => {
            generation.current = request + 1;
            window.clearTimeout(timer);
        };
    }, [plugin, revision, attempt, leaving]);

    const { sheet, state } = result;
    // Keep the subscription alive while hidden so connecting in settings restores the card.
    if (hideDisconnected && (state === "unconfigured" || state === "login_required" || state === "loading")) {
        return null;
    }
    const canFetch = PluginManager.isSupportFeatureMethod(plugin.id, "collections.members");
    const ready = sheet && (sheet.musicList?.length || canFetch);
    const connect = (state === "login_required" || state === "unconfigured") && plugin.userVariables?.length;
    let title = t("discovery_pages.daily_error");
    if (ready) title = result.title || sheet.title || t("discovery_pages.daily_title");
    else if (connect) title = t(state === "unconfigured" ? "discovery_pages.daily_connect" : "discovery_pages.daily_login");
    else if (state === "loading") title = t("discovery_pages.daily_loading");
    else if (state === "updating") title = t("discovery_pages.daily_updating");
    if (playState === "failed") title = t("discovery_pages.daily_play_error");
    const artwork = sheet && getCompactArtworkSrc(sheet, 180);

    function open() {
        if (ready && sheet) {
            navigate(`/main/musicsheet/${encodeURIComponent(plugin.id)}/${encodeURIComponent(sheet.id)}`, {
                state: { sheetItem: canFetch ? sheet : { ...sheet, isImported: true } },
            });
        } else if (connect) {
            showPanel("UserVariables", { variables: plugin.userVariables ?? [], plugin, initValues: variables });
        } else retry((n) => n + 1);
    }

    async function play() {
        if (!sheet || playState === "busy") return;
        const token = generation.current;
        setPlayState("busy");
        try {
            const tracks = [...(sheet.musicList ?? [])];
            if (!tracks.length) {
                const cursors = new Set<string>();
                let cursor: string | null = null;
                do {
                    const page: IPlugin.Results["collections.members"] = await PluginManager.invoke(plugin,
                        "collections.members", { entity: { ...sheet, kind: "sheet", type: "sheet" }, kind: "music", cursor, limit: 100 });
                    if (generation.current !== token) return;
                    tracks.push(...page.items as IMusic.IMusicItem[]);
                    cursor = page.nextCursor;
                    if (cursor && (!page.items.length || cursors.has(cursor) || cursors.size >= 100)) {
                        throw new Error("Invalid daily playlist pagination");
                    }
                    if (cursor) cursors.add(cursor);
                } while (cursor);
            }
            if (!tracks.length) throw new Error("Empty daily playlist");
            await trackPlayer.playMusicWithReplaceQueue(tracks);
            if (generation.current === token) setPlayState("idle");
        } catch {
            if (generation.current === token) setPlayState("failed");
        }
    }

    return (
        <div className="daily-card" data-daily-id={plugin.id} data-enter={enter} data-leaving={leaving}
            inert={leaving} style={{ animationDelay: leaving ? "0ms" : `${Math.min(index, 3) * 35}ms` }}>
            <button type="button" className="daily-open" onClick={playState === "failed" ? play : open} disabled={state === "loading"}>
                <span className="daily-cover">
                    {artwork && !broken ? <img src={artwork} alt="" onError={() => setBroken(true)} />
                        : <span>{new Date().getDate()}</span>}
                </span>
                <span className="daily-copy">
                    <small>{plugin.name}</small>
                    <strong title={title}>{title}</strong>
                </span>
            </button>
            {ready && <button type="button" className="daily-play" onClick={play} disabled={playState === "busy"}
                aria-label={(playState === "failed" ? title : t("music_sheet_like_view.play_all")) + " " + plugin.name}
                title={title}>
                {playState === "busy" ? "…" : playState === "failed" ? "↻" : <SvgAsset iconName="play" size={16} />}
            </button>}
        </div>
    );
}
