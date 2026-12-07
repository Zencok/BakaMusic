import { syncImportedSheetMenu } from "@/renderer/utils/sync-imported-sheet-menu";
import "./index.scss";
import ListItem from "../ListItem";
import CollapsiblePanel from "../CollapsiblePanel";
import { useMatch, useNavigate } from "react-router-dom";
import { Disclosure } from "@headlessui/react";
import MusicSheet, { defaultSheet } from "@/renderer/core/music-sheet";
import SvgAsset from "@/renderer/components/SvgAsset";
import { hideModal, showModal } from "@/renderer/components/Modal";
import { localPluginName } from "@/common/constant";
import { showContextMenu } from "@/renderer/components/ContextMenu";
import { useTranslation } from "react-i18next";
import { useSortedSupportedPlugins } from "@shared/plugin-manager/renderer";


export default function MySheets() {
    const sheetIdMatch = useMatch(
        `/main/musicsheet/${localPluginName}/:sheetId`,
    );
    const currentSheetId = sheetIdMatch?.params?.sheetId;
    const musicSheets = MusicSheet.frontend.useAllSheets();
    const navigate = useNavigate();
    const { t } = useTranslation();

    // Follow plugin-manager order (private.pluginMeta.order)
    const importablePlugins = useSortedSupportedPlugins(
        ["links.resolve", "collections.members"],
        "all",
        "provider",
    );

    return (
        <div className="side-bar-container--my-sheets">
            <Disclosure defaultOpen>
                {({ open }) => (
                    <>
                        <Disclosure.Button className="title side-bar-section-title" as="div" role="button">
                            <div className="side-bar-section-title-main">
                                <div className="side-bar-section-chevron">
                                    <SvgAsset iconName="chevron-right"></SvgAsset>
                                </div>
                                <div className="side-bar-section-text">{t("side_bar.my_sheets")}</div>
                            </div>
                            <div className="side-bar-section-actions">
                                <div
                                    role="button"
                                    className="option-btn"
                                    title={t("plugin.method_import_music_sheet")}
                                    onClick={(e) => {
                                        e.stopPropagation();
                                        showModal("ImportMusicSheet", {
                                            plugins: importablePlugins,
                                        });
                                    }}
                                >
                                    <SvgAsset iconName="arrow-left-end-on-rectangle"></SvgAsset>
                                </div>
                                <div
                                    role="button"
                                    className="option-btn"
                                    title={t("side_bar.create_local_sheet")}
                                    onClick={(e) => {
                                        e.stopPropagation();
                                        showModal("AddNewSheet");
                                    }}
                                >
                                    <SvgAsset iconName="plus"></SvgAsset>
                                </div>
                            </div>
                        </Disclosure.Button>
                        <CollapsiblePanel className="side-bar-sheet-list" open={open}>
                            {musicSheets.map((item) => (
                                <ListItem
                                    key={item.id}
                                    iconName={
                                        item.id === defaultSheet.id ? "heart-outline" : "musical-note"
                                    }
                                    onClick={() => {
                                        if (currentSheetId !== item.id) {
                                            navigate(`/main/musicsheet/${encodeURIComponent(localPluginName)}/${encodeURIComponent(item.id)}`);
                                        }
                                    }}
                                    onContextMenu={(e) => {
                                        if (item.id === defaultSheet.id && !item.importSources?.length) {
                                            return;
                                        }
                                        showContextMenu({
                                            x: e.clientX,
                                            y: e.clientY,
                                            menuItems: [
                                                syncImportedSheetMenu(item, t),
                                                {
                                                    title: t("side_bar.rename_sheet"),
                                                    icon: "pencil-square",
                                                    show: item.id !== defaultSheet.id,
                                                    onClick() {
                                                        showModal("SimpleInputWithState", {
                                                            placeholder: t(
                                                                "modal.create_local_sheet_placeholder",
                                                            ),
                                                            maxLength: 30,
                                                            title: t("side_bar.rename_sheet"),
                                                            defaultValue: item.title,
                                                            async onOk(text) {
                                                                await MusicSheet.frontend.updateSheet(item.id, {
                                                                    title: text,
                                                                });
                                                                hideModal();
                                                            },
                                                        });
                                                    },
                                                },
                                                {
                                                    title: t("side_bar.delete_sheet"),
                                                    icon: "trash",
                                                    show: item.id !== defaultSheet.id,
                                                    onClick() {
                                                        MusicSheet.frontend.removeSheet(item.id).then(() => {
                                                            if (currentSheetId === item.id) {
                                                                navigate(
                                                                    `/main/musicsheet/${encodeURIComponent(localPluginName)}/${defaultSheet.id}`,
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
                                    selected={currentSheetId === item.id}
                                    title={
                                        item.id === defaultSheet.id
                                            ? t("media.default_favorite_sheet_name")
                                            : item.title
                                    }
                                ></ListItem>
                            ))}
                        </CollapsiblePanel>
                    </>
                )}
            </Disclosure>
        </div>
    );
}
