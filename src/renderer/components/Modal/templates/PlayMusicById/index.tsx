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

type MusicEntity = IMusic.IMusicItemPartial & { platform: string; id: string | number };

function requireMusicEntity(value: unknown, platform: string): MusicEntity {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("The input did not resolve to a music track");
    }
    const entity = value as Record<string, unknown>;
    if (entity.platform !== platform
        || (typeof entity.id !== "string" && typeof entity.id !== "number")
        || (typeof entity.id === "string" && !entity.id.trim())
        || (typeof entity.id === "number" && !Number.isSafeInteger(entity.id))
        || (entity.type !== undefined && entity.type !== "music")) {
        throw new Error("Invalid music track identity or ownership");
    }
    return entity as MusicEntity;
}

async function resolveInput(plugin: IPlugin.IPluginDelegate, input: string) {
    const revision = PluginManager.getRegistryRevision();
    const assertCurrent = () => {
        const current = PluginManager.getPluginByHash(plugin.id);
        if (revision !== PluginManager.getRegistryRevision()
            || current?.platform !== plugin.platform || current?.hash !== plugin.hash
            || !(["links.resolve", "entities.get", "media.resolve"] as const).some((capability) =>
                PluginManager.isSupportFeatureMethod(plugin.id, capability))) {
            throw new Error("Music source changed during import; retry the import");
        }
    };
    assertCurrent();
    const text = input.trim();
    if (!text) throw new Error("Missing music track input");
    let entity: MusicEntity;
    if (/^[{[]/.test(text)) {
        entity = requireMusicEntity(JSON.parse(text), plugin.platform);
    } else if (PluginManager.isSupportFeatureMethod(plugin.id, "links.resolve")) {
        const resolved = await PluginManager.invoke(plugin, "links.resolve", { url: text, kind: "music" });
        assertCurrent();
        entity = requireMusicEntity(resolved, plugin.platform);
    } else {
        // Without a link resolver only a bare identifier can be interpreted locally.
        if (/^https?:\/\//i.test(text)) throw new Error("This source cannot resolve share links");
        entity = { platform: plugin.platform, id: text, type: "music" };
    }
    if (PluginManager.isSupportFeatureMethod(plugin.id, "entities.get")) {
        const detail = await PluginManager.invoke(plugin, "entities.get", { entity });
        assertCurrent();
        const validated = requireMusicEntity(detail, plugin.platform);
        if (validated.id !== entity.id) throw new Error("Music track identity changed during import");
        entity = { ...entity, ...validated };
    }
    assertCurrent();
    const nonEmpty = (value: unknown): value is string => typeof value === "string" && !!value.trim();
    const music = {
        ...entity,
        title: nonEmpty(entity.title) ? entity.title : nonEmpty(entity.name) ? entity.name : String(entity.id),
        artist: nonEmpty(entity.artist) ? entity.artist : "",
    };
    await trackPlayer.playMusic(bindMediaToPlugin(music, plugin) as IMusic.IMusicItem);
    assertCurrent();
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
            maxLength={8192}
            placeholder={() => t("plugin.play_by_id_placeholder")}
            plugins={plugins}
            selectLabel={t("plugin_management_page.choose_plugin")}
            submitText={t("plugin.play_by_id_submit")}
            title={t("plugin.method_play_by_id")}
            variant="play-music-by-id"
            onSelectedPluginChange={rememberPlayByIdPlugin}
            onSubmit={async (plugin, id) => {
                let owner = plugin;
                if (/^[{[]/.test(id.trim())) {
                    const input: unknown = JSON.parse(id);
                    if (!input || typeof input !== "object" || Array.isArray(input)) {
                        throw new Error("Invalid music track input");
                    }
                    const platform = (input as Record<string, unknown>).platform;
                    const matching = plugins.find((candidate) => candidate.platform === platform);
                    if (!matching) throw new Error("The JSON source is not available");
                    owner = matching;
                }
                await resolveInput(owner, id);
                rememberPlayByIdPlugin(owner);
                hideModal();
                toast.success(t("plugin.play_by_id_success"));
            }}
        ></PluginInputPanel>
    );
}
