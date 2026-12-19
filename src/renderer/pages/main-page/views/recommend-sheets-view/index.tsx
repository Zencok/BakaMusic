import DailyPicks from "./DailyPicks";
import NoPlugin from "@/renderer/components/NoPlugin";
import { Tab } from "@headlessui/react";
import { useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import Body from "./components/Body";
import { useSortedSupportedPlugins } from "@shared/plugin-manager/renderer";
import DiscoverySourceSwitcher from "../DiscoverySourceSwitcher";
import usePageScrollPosition from "../../hooks/usePageScrollPosition";

import "./index.scss";

export default function RecommendSheetsView() {
    const availablePlugins = useSortedSupportedPlugins(
        ["discovery.playlists", "collections.members"],
        "all",
        "provider",
    );
    const daily = useSortedSupportedPlugins(["discovery.daily"], "all", "provider");
    const navigate = useNavigate();
    const { t } = useTranslation();
    const pageScrollRef = usePageScrollPosition<HTMLDivElement>();

    return (
        <div
            ref={pageScrollRef}
            id="page-container"
            className="page-container recommend-sheets-view--container"
        >

            {(availablePlugins.length || daily.length) ? (
                <div className="discovery-page-heading">
                    <span className="discovery-page-eyebrow">
                        {t("discovery_pages.recommend_eyebrow")}
                    </span>
                    <h1>{t("discovery_pages.recommend_title")}</h1>
                    {!!availablePlugins.length && <p>{t("discovery_pages.recommend_subtitle")}</p>}
                </div>
            ) : null}
            <DailyPicks plugins={daily} curated={!!availablePlugins.length} />
            {!availablePlugins.length && !daily.length && (
                <NoPlugin supportMethod={t("discovery_pages.recommend_title")} height="100%" />
            )}
            {!!availablePlugins.length && (
                <Tab.Group
                    defaultIndex={history.state?.usr?.pluginIndex}
                    onChange={(index) => {
                        if (!availablePlugins[index]) return;
                        const usr = history.state?.usr ?? {};

                        navigate("", {
                            replace: true,
                            state: {
                                ...usr,
                                pluginHash: availablePlugins[index].hash,
                                pluginIndex: index,
                                tag: null,
                            },
                        });
                    }}
                >
                    <header className="discovery-page-header">
                        <DiscoverySourceSwitcher
                            label={t("discovery_pages.source")}
                            plugins={availablePlugins}
                        ></DiscoverySourceSwitcher>
                    </header>
                    <Tab.Panels className={"tab-panels-container"}>
                        {availablePlugins.map((plugin) => (
                            <Tab.Panel className="tab-panel-container" key={plugin.hash}>
                                <Body plugin={plugin}></Body>
                            </Tab.Panel>
                        ))}
                    </Tab.Panels>
                </Tab.Group>
            )}
        </div>
    );
}
