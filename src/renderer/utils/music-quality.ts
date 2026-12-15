import { localPluginName, qualityKeys, qualityText } from "@/common/constant";
import { getInternalData } from "@/common/media-util";
import PluginManager from "@shared/plugin-manager/renderer";
import {
    formatQualitySize,
    getMusicQualitySize,
} from "./music-quality-metadata";

export {
    getQualityAbbr,
} from "./music-quality-metadata";

export interface IMusicQualityChoice {
    value: IMusic.IQualityKey;
    label: string;
    qualityLabel: string;
    sizeText: string;
}

interface IResolvedMusicQualityChoices {
    detailMusic: IMusic.IMusicItem;
    choices: IMusicQualityChoice[];
}

const spatialAudioQualityKeys: IMusic.IQualityKey[] = [
    "dolby",
    "atmos",
    "atmos_plus",
    "atmos_pro",
];

export function isSpatialAudioQuality(quality: IMusic.IQualityKey) {
    return spatialAudioQualityKeys.includes(quality);
}

export function isMasterQuality(quality: IMusic.IQualityKey) {
    return quality === "master";
}

export function getQualityDisplayText(
    quality: IMusic.IQualityKey,
    t: (key: string) => string,
) {
    const translated = t(`media.music_quality_${quality}`);
    if (translated && translated !== `media.music_quality_${quality}`) {
        return translated;
    }
    return qualityText[quality] || quality.toUpperCase();
}

function createMusicQualityChoice(
    quality: IMusic.IQualityKey,
    t: (key: string) => string,
    sizeText = "",
): IMusicQualityChoice {
    const qualityLabel = getQualityDisplayText(quality, t);

    return {
        value: quality,
        qualityLabel,
        sizeText,
        label: sizeText ? `${qualityLabel} (${sizeText})` : qualityLabel,
    };
}

function getAvailableQualityChoices(
    musicItem: IMusic.IMusicItem,
    t: (key: string) => string,
): IMusicQualityChoice[] {
    const downloadedData = getInternalData<IMusic.IMusicItemInternalData>(
        musicItem,
        "downloadData",
    );
    if (musicItem?.platform === localPluginName && downloadedData?.path && downloadedData.quality) {
        const sizeText = formatQualitySize(getMusicQualitySize(musicItem, downloadedData.quality));
        return [createMusicQualityChoice(downloadedData.quality, t, sizeText)];
    }

    const availableQualities = new Set(PluginManager.getMediaQualityKeys(musicItem));

    return [...qualityKeys].reverse()
        .filter((quality) => availableQualities.has(quality))
        .map((quality) => {
            const sizeText = formatQualitySize(getMusicQualitySize(musicItem, quality));
            return createMusicQualityChoice(quality, t, sizeText);
        });
}

export function getPreferredQualityChoices(
    t: (key: string) => string,
    musicItem?: IMusic.IMusicItem | null,
    allowedQualities: readonly IMusic.IQualityKey[] = qualityKeys,
): IMusicQualityChoice[] {
    const allowedQualitySet = new Set(allowedQualities);
    return [...qualityKeys].reverse().filter((quality) =>
        allowedQualitySet.has(quality),
    ).map((quality) => {
        const sizeText = musicItem
            ? formatQualitySize(getMusicQualitySize(musicItem, quality))
            : "";

        return createMusicQualityChoice(quality, t, sizeText);
    });
}

export async function resolveMusicQualityChoices(
    musicItem: IMusic.IMusicItem,
    t: (key: string) => string,
    options?: {
        fallbackToPreferred?: boolean;
    },
): Promise<IResolvedMusicQualityChoices> {
    let detailMusic = musicItem;
    let choices = getAvailableQualityChoices(detailMusic, t);

    if (!choices.length && PluginManager.isSupportFeatureMethod(musicItem.platform, "entities.get")) {
        const musicInfo = await PluginManager.invoke({ platform: musicItem.platform }, "entities.get", { entity: musicItem }).catch((): null => null);

        if (musicInfo && typeof musicInfo === "object") {
            detailMusic = {
                ...musicItem,
                ...musicInfo,
                platform: musicItem.platform,
                id: musicItem.id,
            };
            choices = getAvailableQualityChoices(detailMusic, t);
        }
    }

    if (detailMusic.platform === "cc.baka.am" && choices.some(choice => !choice.sizeText)
        && PluginManager.isSupportFeatureMethod(detailMusic.platform, "media.prepare")) {
        const prepared = await PluginManager.invoke({ platform: detailMusic.platform }, "media.prepare", {
            entity: detailMusic, quality: null, qualityDetails: true,
        }).catch(() => null);
        // Older providers return only resolver context. Keep estimates local to the panel.
        if (prepared && typeof prepared === "object" && "qualities" in prepared
            && prepared.qualities && typeof prepared.qualities === "object") {
            const details = prepared.qualities as Partial<Record<IMusic.IQualityKey, {
                size?: unknown; estimated?: unknown;
            }>>;
            choices = choices.map(choice => {
                const { size, estimated } = details[choice.value] ?? {};
                if (choice.sizeText || typeof size !== "number" || !Number.isSafeInteger(size) || size <= 0) {
                    return choice;
                }
                return createMusicQualityChoice(choice.value, t,
                    (estimated === true ? "≈" : "") + formatQualitySize(size));
            });
        }
    }

    if (!choices.length && options?.fallbackToPreferred) {
        choices = getPreferredQualityChoices(t, detailMusic);
    }

    return {
        detailMusic,
        choices,
    };
}
