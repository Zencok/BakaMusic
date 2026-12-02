import { hideModal } from "../..";
import { useTranslation } from "react-i18next";
import trackPlayer from "@renderer/core/track-player";
import { toast } from "react-toastify";
import {
    getUserPreference,
    setUserPreference,
} from "@/renderer/utils/user-perference";
import PluginInputPanel from "../PluginInputPanel";
import PluginManager from "@shared/plugin-manager/renderer";
import { bindMediaToPlugin } from "@/renderer/core/track-player/plugin-media";

interface IProps {
    plugins: IPlugin.IPluginDelegate[];
}

function rememberPlayByIdPlugin(plugin: IPlugin.IPluginDelegate) {
    if (!plugin?.hash) {
        return;
    }
    setUserPreference("playByIdPluginHash", plugin.id);
}

export default function PlayMusicById(props: IProps) {
    const { plugins } = props;
    const { t } = useTranslation();
    const rememberedPluginHash = getUserPreference("playByIdPluginHash");

    return (
        <PluginInputPanel
            cancelText={t("common.cancel")}
            emptySupportMethod={t("plugin.method_play_by_id")}
            errorText={t("plugin.play_by_id_failed")}
            hintMethod="links.resolve"
            hintTitle={t("plugin.input_panel_hints")}
            hints={[t("plugin.play_by_id_hint")]}
            iconName="identification"
            initialPluginHash={rememberedPluginHash}
            inputLabel={t("plugin.play_by_id_input_label")}
            loadingText={t("plugin.play_by_id_loading")}
            maxLength={200}
            placeholder={() => t("plugin.play_by_id_placeholder")}
            plugins={plugins}
            selectLabel={t("plugin_management_page.choose_plugin")}
            submitText={t("plugin.play_by_id_submit")}
            title={t("plugin.method_play_by_id")}
            variant="play-music-by-id"
            onSelectedPluginChange={rememberPlayByIdPlugin}
            onSubmit={async (plugin, id) => {
                if (PluginManager.isSupportFeatureMethod(plugin.id, "links.resolve")) {
                    const revision = PluginManager.getRegistryRevision();
                    const entity = await PluginManager.invoke(plugin, "links.resolve", { url: id, kind: "music" });
                    if (revision !== PluginManager.getRegistryRevision()
                        || !entity || entity.platform !== plugin.platform
                        || (typeof entity.id !== "string" && typeof entity.id !== "number")
                        || entity.id === "" || (typeof entity.id === "number" && !Number.isFinite(entity.id))
                        || (entity.type && entity.type !== "music")) {
                        throw new Error("The input did not resolve to a music track");
                    }
                    await trackPlayer.playMusic(bindMediaToPlugin(entity, plugin) as IMusic.IMusicItem);
                } else {
                    await trackPlayer.playMusicByPluginId(plugin, id);
                }
                hideModal();
                toast.success(t("plugin.play_by_id_success"));
            }}
        ></PluginInputPanel>
    );
}
