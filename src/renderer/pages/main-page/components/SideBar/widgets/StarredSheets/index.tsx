import { syncImportedSheetMenu } from "@/renderer/utils/sync-imported-sheet-menu";
import "./index.scss";
import ListItem from "../ListItem";
import CollapsiblePanel from "../CollapsiblePanel";
import { useMatch, useNavigate } from "react-router-dom";
import { Disclosure } from "@headlessui/react";
import MusicSheet, { defaultSheet } from "@/renderer/core/music-sheet";
import { localPluginName } from "@/common/constant";
import { showContextMenu } from "@/renderer/components/ContextMenu";
import { useTranslation } from "react-i18next";
import SvgAsset from "@/renderer/components/SvgAsset";

export default function StarredSheets() {
    const sheetIdMatch = useMatch("/main/musicsheet/:platform/:sheetId");

    const currentPlatform = sheetIdMatch?.params?.platform;
    const currentSheetId = sheetIdMatch?.params?.sheetId;

    const starredSheets = MusicSheet.frontend.useAllStarredSheets();

    const navigate = useNavigate();
    const { t } = useTranslation();

    return (
        <div className="side-bar-container--starred-sheets">
            <Disclosure defaultOpen>
                {({ open }) => (
                    <>
                        <Disclosure.Button className="title side-bar-section-title" as="div" role="button">
                            <div className="side-bar-section-title-main">
                                <div className="side-bar-section-chevron">
                                    <SvgAsset iconName="chevron-right"></SvgAsset>
                                </div>
                                <div className="side-bar-section-text">{t("side_bar.starred_sheets")}</div>
                            </div>
                        </Disclosure.Button>
                        <CollapsiblePanel className="side-bar-sheet-list" open={open}>
                            {starredSheets.map((item) => (
                                <ListItem
                                    key={`${item.platform}:${item.id}`}
                                    iconName={"musical-note"}
                                    onClick={() => {
                                        if (
                                            !(
                                                currentSheetId === item.id &&
                            currentPlatform === item.platform
                                            )
                                        ) {
                                            const favoriteType = item.$$favoriteType;
                                            if (favoriteType === "album") {
                                                navigate(`/main/album/${encodeURIComponent(item.platform)}/${encodeURIComponent(item.id)}`, {
                                                    state: {
                                                        albumItem: item,
                                                    },
                                                });
                                            } else if (favoriteType === "toplist") {
                                                navigate(`/main/toplist-detail/${encodeURIComponent(item.platform)}`, {
                                                    state: {
                                                        toplist: item,
                                                    },
                                                });
                                            } else {
                                                // 旧收藏项和远程歌单继续走歌单详情。
                                                navigate(`/main/musicsheet/${encodeURIComponent(item.platform)}/${encodeURIComponent(item.id)}`, {
                                                    state: {
                                                        sheetItem: item,
                                                    },
                                                });
                                            }
                                        }
                                    }}
                                    onContextMenu={(e) => {
                                        showContextMenu({
                                            x: e.clientX,
                                            y: e.clientY,
                                            menuItems: [
                                                syncImportedSheetMenu(item, t, true),
                                                {
                                                    title: t("side_bar.unstar_sheet"),
                                                    icon: "trash",
                                                    onClick() {
                                                        MusicSheet.frontend.unstarMusicSheet(item).then(() => {
                                                            if (
                                                                currentSheetId === item.id &&
                            currentPlatform === item.platform
                                                            ) {
                                                                navigate(
                                                                    `/main/musicsheet/${localPluginName}/${defaultSheet.id}`,
                                                                    {
                                                                        replace: true,
                                                                    },
                                                                );
                                                            }
                                                        });
                                                    },
                                                },
                                            ],
                                        });
                                    }}
                                    selected={
                                        currentSheetId === item.id && currentPlatform === item.platform
                                    }
                                    title={item.title}
                                ></ListItem>
                            ))}
                        </CollapsiblePanel>
                    </>
                )}
            </Disclosure>
        </div>
    );
}
