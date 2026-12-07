import { useState } from "react";
import { Listbox } from "@headlessui/react";
import { useTranslation } from "react-i18next";
import { toast } from "react-toastify";
import useAppConfig from "@/hooks/useAppConfig";
import SvgAsset from "@/renderer/components/SvgAsset";
import PluginManager, { usePluginRegistryState } from "@shared/plugin-manager/renderer";
import { supportsPublicResolverBinding } from "@shared/plugin-manager/binding-policy";
import "./index.scss";

export default function PluginResolverControl({ plugin, plugins, busy, runMutation }: {
    plugin: IPlugin.IPluginDelegate;
    plugins: IPlugin.IPluginDelegate[];
    busy: boolean;
    runMutation: (operation: () => Promise<void>) => Promise<void>;
}) {
    const { t } = useTranslation();
    const { resolverBindings } = usePluginRegistryState();
    const meta = useAppConfig("private.pluginMeta") ?? {};
    const [saving, setSaving] = useState(false);
    const [result, setResult] = useState("");
    const compatible = (provider: IPlugin.IPluginDelegate, resolver: IPlugin.IPluginDelegate) =>
        supportsPublicResolverBinding(provider) && resolver.kind === "resolver"
        && resolver.capabilities.includes("media.resolve") && !!provider.sourceId
        && resolver.sources?.includes(provider.sourceId)
        && !meta[provider.id]?.disabled && !meta[resolver.id]?.disabled;

    async function bind(resolverId: string) {
        setSaving(true);
        try {
            await runMutation(() => PluginManager.setResolverBinding(plugin.id, resolverId || null));
        } catch {
            toast.error(t("plugin_management_page.binding_failed"));
        } finally {
            setSaving(false);
        }
    }

    async function applyAll() {
        const targets = plugins.filter((provider) => compatible(provider, plugin));
        setSaving(true);
        setResult("");
        try {
            await runMutation(async () => {
                let succeeded = 0;
                const failures: string[] = [];
                for (const provider of targets) {
                    try {
                        await PluginManager.setResolverBinding(provider.id, plugin.id);
                        succeeded += 1;
                    } catch (error) {
                        failures.push(`${provider.name}: ${error instanceof Error ? error.message : String(error)}`);
                    }
                }
                setResult([t("plugin_management_page.resolver_apply_result", { succeeded, failed: failures.length }), ...failures].join("\n"));
            });
        } catch {
            toast.error(t("plugin_management_page.binding_failed"));
        } finally {
            setSaving(false);
        }
    }

    if (plugin.kind === "provider") {
        if (!supportsPublicResolverBinding(plugin)) return <div className="plugin-card-resolver">
            <span className="plugin-card-resolver-placeholder">
                <SvgAsset iconName="speaker-wave" size={14}></SvgAsset>
                <span>{t("plugin_management_page.no_resolver_configuration")}</span>
            </span>
        </div>;
        const selected = resolverBindings.find((binding) => binding.providerId === plugin.id)?.resolverId ?? "";
        const available = plugins.filter((resolver) => compatible(plugin, resolver));
        const selectedName = selected ? available.find((resolver) => resolver.id === selected)?.name
            ?? t("plugin_management_page.binding_unavailable") : t("plugin_management_page.provider_playback");
        return <div className="plugin-card-resolver" aria-busy={saving}>
            <Listbox value={selected} onChange={(value) => void bind(value)}
                disabled={busy || saving || !!meta[plugin.id]?.disabled}>
                <div className="resolver-binding-select">
                    <Listbox.Button className="plugin-card-resolver-button" aria-label={t("plugin_management_page.playback_binding_for", { name: plugin.name })}>
                        <SvgAsset iconName="speaker-wave" size={14}></SvgAsset>
                        <span>{selectedName}</span><SvgAsset iconName="chevron-down" size={12}></SvgAsset>
                    </Listbox.Button>
                    <Listbox.Options className="plugin-manager-format-options" data-modal-layer-open="true">
                        <Listbox.Option className="plugin-manager-format-option" value="">{t("plugin_management_page.provider_playback")}</Listbox.Option>
                        {available.map((resolver) => <Listbox.Option className="plugin-manager-format-option" key={resolver.id} value={resolver.id}>{resolver.name}</Listbox.Option>)}
                    </Listbox.Options>
                </div>
            </Listbox>
        </div>;
    }
    if (plugin.kind !== "resolver" || !plugin.capabilities.includes("media.resolve")) return null;
    const targets = plugins.filter((provider) => compatible(provider, plugin));
    return <div className="plugin-card-resolver" aria-busy={saving}>
        <button type="button" className="plugin-card-resolver-button resolver-binding-apply"
            disabled={busy || saving || !targets.length}
            title={!targets.length ? t("plugin_management_page.no_compatible_providers") : targets.map((provider) => provider.name).join(", ")}
            onClick={() => void applyAll()}>
            <SvgAsset iconName="arrow-path" size={14}></SvgAsset>
            <span>{t("plugin_management_page.apply_resolver_all")} ({targets.length})</span>
        </button>
        {result ? <p className="resolver-binding-result" role="status">{result}</p> : null}
    </div>;
}
