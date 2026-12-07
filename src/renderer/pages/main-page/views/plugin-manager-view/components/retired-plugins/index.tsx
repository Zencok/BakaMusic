import { useRef, useState } from "react";
import { Listbox } from "@headlessui/react";
import { useTranslation } from "react-i18next";
import { toast } from "react-toastify";
import useAppConfig from "@/hooks/useAppConfig";
import { hideModal, showModal } from "@/renderer/components/Modal";
import SvgAsset from "@/renderer/components/SvgAsset";
import { migratePluginData, releaseSuspendedPluginMigrationForRemoval } from "@renderer/core/plugin-migration";
import PluginManager from "@shared/plugin-manager/renderer";
import "./index.scss";

export default function RetiredPlugins({ plugins, retiredPlugins, runMutation }: {
    plugins: IPlugin.IPluginDelegate[];
    runMutation: (operation: () => Promise<void>) => Promise<void>;
    retiredPlugins: IPlugin.RetiredPlugin[];
}) {
    const { t } = useTranslation();
    const meta = useAppConfig("private.pluginMeta") ?? {};
    const [expandedId, setExpandedId] = useState<string | null>(null);
    const [targets, setTargets] = useState<Record<string, string>>({});
    const [busyId, setBusyId] = useState<string | null>(null);
    const [errors, setErrors] = useState<Record<string, string>>({});
    const mutationRef = useRef(false);
    const providers = plugins.filter((plugin) => plugin.kind === "provider" && !meta[plugin.id]?.disabled);

    function displayName(plugin: IPlugin.RetiredPlugin) {
        const name = plugin.name || plugin.platform;
        return name && !/^[a-f0-9]{64}(?:\.m?js)?$/i.test(name)
            ? name : t("plugin_management_page.unnamed_old_plugin");
    }

    async function run(plugin: IPlugin.RetiredPlugin, operation: () => Promise<void>) {
        if (mutationRef.current) return;
        mutationRef.current = true;
        setBusyId(plugin.id);
        setErrors((previous) => ({ ...previous, [plugin.id]: "" }));
        try {
            await runMutation(operation);
        } catch (error) {
            const message = error instanceof Error ? error.message : "";
            const key = message.includes("plugin_migration_busy")
                ? "plugin_management_page.migration_busy"
                : message.includes("plugin_migration_collision")
                    ? "plugin_management_page.migration_collision"
                    : message.includes("migration_ambiguous_owner")
                        ? "plugin_management_page.migration_ambiguous_owner"
                        : message.includes("migration_identity_unavailable")
                            ? "plugin_management_page.migration_identity_unavailable"
                            : "plugin_management_page.migration_failed";
            setErrors((previous) => ({ ...previous, [plugin.id]: t(key) }));
        } finally {
            mutationRef.current = false;
            setBusyId(null);
        }
    }

    function confirmMigration(plugin: IPlugin.RetiredPlugin, targetId: string) {
        const target = providers.find((provider) => provider.id === targetId);
        if (!target) return;
        const confirmedPlatform = !plugin.platform ? plugin.declaredPlatform : undefined;
        showModal("Reconfirm", {
            title: t("plugin_management_page.migrate_to", { name: target.name }),
            content: t("plugin_management_page.migration_confirm", {
                source: displayName(plugin), target: target.name,
            }) + (confirmedPlatform ? "\n\n" + t("plugin_management_page.migration_declared_platform_confirm", {
                platform: confirmedPlatform,
            }) : ""),
            onConfirm() {
                hideModal();
                void run(plugin, async () => {
                    const ticket = await PluginManager.beginRetiredMigration(plugin.id, target.id, confirmedPlatform);
                    await migratePluginData(ticket.aliases);
                    await PluginManager.completeRetiredMigration(ticket.id, ticket.targetId);
                    toast.success(t("plugin_management_page.migration_success"));
                });
            },
        });
    }

    function confirmRemoval(plugin: IPlugin.RetiredPlugin) {
        showModal("Reconfirm", {
            title: t("plugin_management_page.remove_old_plugin"),
            content: t("plugin_management_page.remove_old_plugin_confirm", { name: displayName(plugin) }),
            onConfirm() {
                hideModal();
                void run(plugin, async () => {
                    await PluginManager.removeRetiredPlugin(plugin.id);
                    if (plugin.migrationPending && plugin.migrationTargetId) {
                        releaseSuspendedPluginMigrationForRemoval(plugin.migrationTargetId);
                    }
                    toast.success(t("plugin_management_page.uninstall_successfully", { plugin: displayName(plugin) }));
                });
            },
        });
    }

    if (!retiredPlugins.length) return null;

    return <section className="plugin-manager-section retired-plugin-section" aria-labelledby="retired-plugin-title">
        <div className="plugin-manager-section-header">
            <h2 id="retired-plugin-title" className="plugin-manager-section-title">
                {t(retiredPlugins.every((plugin) => plugin.kind === "resolver")
                    ? "plugin_management_page.plugin_needs_attention" : "plugin_management_page.stopped_plugins")}
                <span className="plugin-manager-section-count">{retiredPlugins.length}</span>
            </h2>
        </div>
        <div className="retired-plugin-list">
            {retiredPlugins.map((plugin) => {
                const legacy = plugin.reason === "legacy_format";
                const name = displayName(plugin);
                const expanded = expandedId === plugin.id;
                const targetId = plugin.migrationTargetId || targets[plugin.id] || "";
                const targetAvailable = providers.some((provider) => provider.id === targetId);
                return <article className="retired-plugin-card" key={plugin.id} aria-busy={busyId === plugin.id}>
                    <div className="retired-plugin-head">
                        <span className="retired-plugin-icon" aria-hidden="true">
                            <SvgAsset iconName="musical-note" size={22}></SvgAsset>
                        </span>
                        <div className="retired-plugin-identity">
                            <h3>{name}</h3>
                            <div className="retired-plugin-meta">
                                {plugin.version ? <span>{plugin.version}</span> : null}
                                {plugin.author ? <span>{plugin.author}</span> : null}
                                <span>{t(plugin.kind === "resolver" ? "plugin_management_page.import_format_lx"
                                    : legacy ? "plugin_management_page.legacy_plugin" : "plugin_management_page.plugin_needs_attention")}</span>
                            </div>
                        </div>
                        <span className="retired-plugin-status">
                            {t(legacy ? "plugin_management_page.disabled_pending_migration" : "plugin_management_page.plugin_not_loaded")}
                        </span>
                        <button type="button" className="retired-plugin-remove-button" disabled={busyId !== null}
                            aria-label={`${t("plugin_management_page.remove_old_plugin")}: ${name}`}
                            onClick={() => confirmRemoval(plugin)}>
                            <SvgAsset iconName="trash" size={16}></SvgAsset>
                            {t("plugin_management_page.remove_old_plugin")}
                        </button>
                    </div>
                    <div className="retired-plugin-notice">
                        <p>{t(legacy ? "plugin_management_page.stopped_plugins_description"
                            : plugin.reason === "duplicate_id" ? "plugin_management_page.duplicate_plugin_hint"
                                : "plugin_management_page.invalid_plugin_hint")}</p>
                        <div className="retired-plugin-actions">
                            {legacy ? <button
                                type="button"
                                className="retired-plugin-migrate-button"
                                disabled={busyId !== null}
                                aria-expanded={expanded}
                                aria-controls={`retired-migration-${plugin.id}`}
                                onClick={() => setExpandedId(expanded ? null : plugin.id)}
                            >
                                <SvgAsset iconName="arrow-path" size={16}></SvgAsset>
                                {t(busyId === plugin.id ? "plugin_management_page.migrating" : "plugin_management_page.migrate_to_new")}
                            </button> : null}
                        </div>
                    </div>
                    {expanded ? <div className="retired-plugin-target" id={`retired-migration-${plugin.id}`}>
                        {plugin.migrationTargetId ? <p>{t("plugin_management_page.migration_resume_hint", {
                            name: plugin.migrationTargetName || providers.find((provider) => provider.id === plugin.migrationTargetId)?.name
                                || t("plugin_management_page.migration_previous_target"),
                        })}</p> : null}
                        {providers.length ? <>
                            <label htmlFor={`retired-target-${plugin.id}`}>{t("plugin_management_page.migration_target")}</label>
                            <div className="retired-plugin-target-controls">
                                <Listbox value={targetAvailable ? targetId : ""} disabled={busyId !== null || !!plugin.migrationTargetId}
                                    onChange={(value) => setTargets((previous) => ({ ...previous, [plugin.id]: value }))}>
                                    <div className="retired-plugin-target-select">
                                        <Listbox.Button id={`retired-target-${plugin.id}`} className="retired-plugin-target-button"
                                            aria-label={t("plugin_management_page.migration_target")}>
                                            <span>{providers.find((provider) => provider.id === targetId)?.name ?? t("plugin_management_page.choose_migration_target")}</span>
                                            <SvgAsset iconName="chevron-down" size={14}></SvgAsset>
                                        </Listbox.Button>
                                        <Listbox.Options className="plugin-manager-format-options" data-modal-layer-open="true">
                                            <Listbox.Option className="plugin-manager-format-option" value="">{t("plugin_management_page.choose_migration_target")}</Listbox.Option>
                                            {providers.map((provider) => <Listbox.Option className="plugin-manager-format-option" key={provider.id} value={provider.id}>{provider.name}</Listbox.Option>)}
                                        </Listbox.Options>
                                    </div>
                                </Listbox>
                                <button type="button" className="retired-plugin-migrate-button" disabled={busyId !== null || !targetAvailable}
                                    onClick={() => confirmMigration(plugin, targetId)}>
                                    {t("plugin_management_page.confirm_migration")}
                                </button>
                            </div>
                            <p>{t("plugin_management_page.migration_source_hint")}</p>
                        </> : <p>{t("plugin_management_page.no_migration_target")}</p>}
                    </div> : null}
                    {errors[plugin.id] ? <p className="retired-plugin-error" role="alert">{errors[plugin.id]}</p> : null}
                </article>;
            })}
        </div>
    </section>;
}
