import { useLocation, useParams } from "react-router-dom";
import Header from "./components/Header";
import { useEffect, useMemo, useState } from "react";
import Body from "./components/Body";
import { initQueryResult, queryResultStore } from "./store";
import PluginManager from "@shared/plugin-manager/renderer";
import ErrorAlert from "@/renderer/components/ErrorAlert";

function isBlankAvatar(avatar?: string | null): boolean {
    const text = (avatar ?? "").trim();
    if (!text) {
        return true;
    }
    // Netease default placeholder
    if (text.includes("5639395138885805")) {
        return true;
    }
    return false;
}

export default function ArtistView() {
    const params = useParams();
    const location = useLocation();

    const routeArtistItem = useMemo(() => {
        // Prefer React Router location.state; fall back to history.usr (RR internal).
        const fromLocation =
            location.state && typeof location.state === "object"
                ? (location.state as { artistItem?: IArtist.IArtistItem }).artistItem
                : undefined;
        const fromHistory =
            typeof history !== "undefined" && history.state && typeof history.state === "object"
                ? (history.state as { usr?: { artistItem?: IArtist.IArtistItem } }).usr
                    ?.artistItem
                : undefined;
        const artistInState = fromLocation ?? fromHistory ?? {};

        return {
            ...artistInState,
            platform: params?.platform ?? (artistInState as IArtist.IArtistItem).platform ?? "",
            id: (artistInState as IArtist.IArtistItem).id ?? params?.id ?? "",
            name: (artistInState as IArtist.IArtistItem).name ?? "",
            avatar: (artistInState as IArtist.IArtistItem).avatar ?? "",
            type: "artist",
            kind: "artist",
        } as IArtist.IArtistItem;
    }, [params?.platform, params?.id, location.state]);

    const [artistItem, setArtistItem] = useState(routeArtistItem);
    const [metadataError, setMetadataError] = useState<string>();
    const [metadataAttempt, setMetadataAttempt] = useState(0);

    // Sync route identity into local state
    useEffect(() => {
        setArtistItem(routeArtistItem);
    }, [routeArtistItem]);

    // Reset store only when leaving the page or switching artist — not every re-render
    useEffect(() => {
        queryResultStore.setValue(initQueryResult);
        return () => {
            queryResultStore.setValue(initQueryResult);
        };
    }, [routeArtistItem.platform, routeArtistItem.id]);

    // Song-context navigation often has id only; fetch avatar/description (wy/kg getArtistInfo).
    useEffect(() => {
        setMetadataError(undefined);
        if (!routeArtistItem.platform || routeArtistItem.id === "") {
            return;
        }
        if (!PluginManager.isSupportFeatureMethod(routeArtistItem.platform, "entities.get")) {
            return;
        }
        if (!isBlankAvatar(routeArtistItem.avatar) && routeArtistItem.description) {
            return;
        }

        let cancelled = false;
        void (async () => {
            try {
                const info = await PluginManager.invoke(routeArtistItem, "entities.get", { entity: routeArtistItem });
                if (cancelled || !info || typeof info !== "object") {
                    return;
                }
                setArtistItem((prev) => ({
                    ...prev,
                    ...info,
                    id: prev.id,
                    platform: prev.platform,
                    name: info.name || prev.name,
                    description: info.description || prev.description,
                    avatar: !isBlankAvatar(info.avatar)
                        ? String(info.avatar).trim()
                        : !isBlankAvatar(prev.avatar)
                            ? String(prev.avatar).trim()
                            : "",
                }));
            } catch (error) {
                if (!cancelled) {
                    setMetadataError(error instanceof Error ? error.message : String(error));
                }
            }
        })();

        return () => {
            cancelled = true;
        };
    }, [routeArtistItem, metadataAttempt]);

    return (
        <div id="page-container" className="page-container artist-view--container">
            <Header artistItem={artistItem}></Header>
            <ErrorAlert
                message={metadataError}
                onRetry={() => setMetadataAttempt((attempt) => attempt + 1)}
            ></ErrorAlert>
            <Body artistItem={artistItem}></Body>
        </div>
    );
}
