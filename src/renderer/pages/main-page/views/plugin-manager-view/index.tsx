import { hideModal, showModal } from "@/renderer/components/Modal";
import { showContextMenu } from "@/renderer/components/ContextMenu";
import PluginTable from "./components/plugin-table";
import SvgAsset from "@/renderer/components/SvgAsset";
import "./index.scss";
import {
    getUserPreference,
    useUserPreference,
} from "@/renderer/utils/user-perference";
import { toast } from "react-toastify";
import { Listbox } from "@headlessui/react";
import { useTranslation } from "react-i18next";
import { dialogUtil } from "@shared/utils/renderer";
import PluginManager, {
    usePluginRegistryState,
    useSortedPlugins,
} from "@shared/plugin-manager/renderer";
import { useCallback, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import PluginLogConsole from "./components/plugin-log-console";
import RetiredPlugins from "./components/retired-plugins";
import { getSubscriptionUpdateOptions, pluginImportKinds } from "./import-format";

import { uninstallSelectedPlugins, updateSelectedPlugins } from "./batch-update";

export default function PluginManagerView() {
    const { t } = useTranslation();
    const plugins = useSortedPlugins();
    const currentPluginsRef = useRef(plugins);
    currentPluginsRef.current = plugins;
    const { retiredPlugins } = usePluginRegistryState();
    const [subscriptionList] = useUserPreference("subscription");
    const [logConsoleOpen, setLogConsoleOpen] = useState(false);
    const closeLogConsole = useCallback(() => setLogConsoleOpen(false), []);
    const [importKind, setImportKind] = useState<IPlugin.ImportKind>("auto");
    const [batchMode, setBatchMode] = useState(false);
    const [selectedHashes, setSelectedHashes] = useState<Set<string>>(new Set());
    const [busy, setBusy] = useState(false);
    const mutationRef = useRef(false);
    const [batchSummary, setBatchSummary] = useState("");
    const [batchErrors, setBatchErrors] = useState<string[]>([]);
    const [activeKind, setActiveKind] = useState<"provider" | "resolver">("provider");
    const providers = plugins.filter((plugin) => plugin.kind === "provider");
    const resolvers = plugins.filter((plugin) => plugin.kind === "resolver");
    const visiblePlugins = activeKind === "provider" ? providers : resolvers;
    const selectedPlugins = visiblePlugins.filter((plugin) => selectedHashes.has(plugin.hash));
    const allSelected = visiblePlugins.length > 0 && selectedPlugins.length === visiblePlugins.length;
    const visibleRetiredPlugins = retiredPlugins.filter((plugin) => (plugin.kind ?? "provider") === activeKind);
    const hasVisiblePlugins = visiblePlugins.length > 0 || visibleRetiredPlugins.length > 0;

    function onTabKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
        let nextKind: typeof activeKind;
        if (event.key === "Home") {
            nextKind = "provider";
        } else if (event.key === "End") {
            nextKind = "resolver";
        } else if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            nextKind = activeKind === "provider" ? "resolver" : "provider";
        } else {
            return;
        }
        event.preventDefault();
        if (busy) return;
        setActiveKind(nextKind);
        setSelectedHashes(new Set());
        document.getElementById(`plugin-manager-tab-${nextKind}`)?.focus();
    }

    async function runMutation(operation: () => Promise<void>) {
        if (mutationRef.current) return;
        mutationRef.current = true;
        setBusy(true);
        try {
            await operation();
        } finally {
            mutationRef.current = false;
            setBusy(false);
        }
    }

    async function updateSelection() {
        if (mutationRef.current) return;
        mutationRef.current = true;
        setBusy(true);
        setBatchSummary("");
        setBatchErrors([]);
        try {
            const result = await updateSelectedPlugins(
                selectedPlugins,
                (url, options) => PluginManager.installPluginFromRemote(url, options),
            );
            setBatchSummary(t("plugin_management_page.batch_result", {
                succeeded: result.succeeded, failed: result.failures.length, skipped: result.skipped,
            }));
            setBatchErrors(result.failures.map(({ plugin, error }) => `${plugin}: ${error}`));
        } finally {
            mutationRef.current = false;
            setBusy(false);
        }
    }

    async function onInstallFromLocal() {
        if (mutationRef.current) return;
        mutationRef.current = true;
        setBusy(true);
        try {
            const result = await dialogUtil.showOpenDialog({
                title: t("plugin_management_page.choose_plugin"),
                buttonLabel: t("plugin_management_page.install"),
                filters: [
                    {
                        extensions: ["js", "json"],
                        name: t("plugin_management_page.plugin_files"),
                    },
                ],
            });
            if (result.canceled || !result.filePaths[0]) {
                return;
            }
            await PluginManager.installPluginFromLocal(result.filePaths[0], { kind: importKind });
            toast.success(t("plugin_management_page.install_successfully"));
        } catch (error) {
            toast.warn(
                `${t("plugin_management_page.install_failed")}: ${
                    (error as Error)?.message ??
                    t("plugin_management_page.invalid_plugin")
                }`,
            );
        } finally {
            mutationRef.current = false;
            setBusy(false);
        }
    }

    function onInstallFromNetwork() {
        if (mutationRef.current) return;
        showModal("SimpleInputWithState", {
            title: t("plugin_management_page.install_plugin_from_network") +
                ` · ${t(`plugin_management_page.import_format_${importKind}`)}`,
            placeholder: t(
                "plugin_management_page.plugin_url_hint",
            ),
            okText: t("plugin_management_page.install"),
            loadingText: t("plugin_management_page.installing"),
            withLoading: true,
            hints: [t(`plugin_management_page.import_${importKind}_hint`)],
            async onOk(text) {
                const url = new URL(text.trim());
                if (!["https:", "http:"].includes(url.protocol)) {
                    throw new Error(t("plugin_management_page.plugin_url_hint"));
                }
                if (mutationRef.current) throw new Error(t("plugin_management_page.installing"));
                mutationRef.current = true;
                setBusy(true);
                try {
                    return await PluginManager.installPluginFromRemote(text.trim(), { kind: importKind });
                } finally {
                    mutationRef.current = false;
                    setBusy(false);
                }
            },
            onPromiseResolved() {
                toast.success(t("plugin_management_page.install_successfully"));
                hideModal();
            },
            onPromiseRejected(error) {
                toast.warn(
                    `${t("plugin_management_page.install_failed")}: ${
                        error?.message ?? t("plugin_management_page.invalid_plugin")
                    }`,
                );
            },
        });
    }

    function confirmUninstallSelection() {
        if (mutationRef.current || !selectedPlugins.length) return;
        const snapshot = selectedPlugins.map(({ id, name }) => ({ id, name }));
        const ids = new Set(snapshot.map((plugin) => plugin.id));
        showModal("Reconfirm", {
            title: t("plugin_management_page.uninstall_selected"),
            content: `${t("plugin_management_page.confirm_uninstall_selected", { count: snapshot.length })}\n${snapshot.map((plugin) => plugin.name).join("、")}`,
            async onConfirm() {
                hideModal();
                await runMutation(async () => {
                    setBatchSummary("");
                    setBatchErrors([]);
                    const result = await uninstallSelectedPlugins(
                        currentPluginsRef.current.filter((plugin) => ids.has(plugin.id)),
                        (hash) => PluginManager.uninstallPlugin(hash),
                    );
                    setBatchSummary(t("plugin_management_page.batch_uninstall_result", {
                        succeeded: result.succeeded, failed: result.failures.length,
                    }));
                    setBatchErrors(result.failures.map(({ plugin, error }) => `${plugin}: ${error}`));
                    const failedIds = new Set(result.failures.map((failure) => failure.id));
                    setSelectedHashes(new Set(currentPluginsRef.current.filter((plugin) => failedIds.has(plugin.id)).map((plugin) => plugin.hash)));
                });
            },
        });
    }

    async function onUpdateSubscriptions() {
        if (mutationRef.current) return;
        const currentSubscriptions = (
            getUserPreference("subscription") ??
            subscriptionList ??
            []
        )
            .map((subscription) => ({
                ...subscription,
                srcUrl: (subscription.srcUrl ?? "").trim(),
            }))
            .filter((subscription) => subscription.srcUrl);

        if (!currentSubscriptions.length) {
            toast.warn(t("plugin_management_page.no_subscription"));
            return;
        }

        mutationRef.current = true;
        setBusy(true);
        showModal("Loading", {
            title: t("plugin_management_page.update_subscription"),
            text: t("plugin_management_page.installing"),
        });

        const failedErrors: Error[] = [];
        for (const subscription of currentSubscriptions) {
            try {
                await PluginManager.installPluginFromRemote(
                    subscription.srcUrl,
                    getSubscriptionUpdateOptions(plugins, subscription.srcUrl),
                );
            } catch (error) {
                failedErrors.push(error as Error);
            }
        }

        hideModal();
        mutationRef.current = false;
        setBusy(false);

        if (!failedErrors.length) {
            toast.success(t("plugin_management_page.update_successfully"));
            return;
        }

        toast.error(
            `${t("plugin_management_page.update_failed")} ` +
            `(${failedErrors.length}/${currentSubscriptions.length}): ${
                failedErrors[0]?.message ??
                t("plugin_management_page.invalid_plugin")
            }`,
        );
    }

    function openManageMenu(event: MouseEvent<HTMLButtonElement>) {
        event.stopPropagation();
        const rect = event.currentTarget.getBoundingClientRect();
        showContextMenu({
            x: rect.right,
            y: rect.bottom,
            placement: "bottom-end",
            menuItems: [
                {
                    icon: "playlist",
                    title: t("plugin_management_page.subscription_setting"),
                    onClick: () => showModal("PluginSubscription"),
                },
                {
                    icon: "arrow-path",
                    title: t("plugin_management_page.update_subscription"),
                    onClick: () => void onUpdateSubscriptions(),
                },
            ],
        });
    }

    return (
        <div
            id="page-container"
            className="page-container plugin-manager-view-container"
        >
            <div className="plugin-manager-content">
                <header className="discovery-page-header plugin-manager-header">
                    <div className="discovery-page-heading plugin-manager-heading">
                        <span className="discovery-page-eyebrow">{t("plugin_management_page.page_eyebrow")}</span>
                        <h1>
                            {t("plugin_management_page.plugin_management")}
                        </h1>
                        <p>
                            {t("plugin_management_page.page_description")}
                        </p>
                    </div>
                    <div className="plugin-manager-header-actions">
                        <button
                            type="button"
                            className="plugin-manager-log-button"
                            aria-expanded={logConsoleOpen}
                            aria-haspopup="dialog"
                            onClick={() => setLogConsoleOpen(true)}
                        >
                            <SvgAsset iconName="code-bracket-square" size={17}></SvgAsset>
                            <span>{t("plugin_management_page.plugin_logs")}</span>
                        </button>
                        <button
                            type="button"
                            className="plugin-manager-more-button"
                            aria-label={t("plugin_management_page.more_actions")}
                            title={t("plugin_management_page.more_actions")}
                            aria-haspopup="menu"
                            disabled={busy}
                            onClick={openManageMenu}
                        >
                            <SvgAsset iconName="ellipsis-horizontal" size={19}></SvgAsset>
                        </button>
                    </div>
                </header>

                <section className="plugin-manager-import-toolbar" aria-label={t("plugin_management_page.install_plugin")}>
                    <Listbox value={importKind} onChange={setImportKind} disabled={busy}>
                        <div className="plugin-manager-format-filter">
                            <Listbox.Label className="plugin-manager-import-label">
                                {t("plugin_management_page.import_format")}
                            </Listbox.Label>
                            <Listbox.Button id="plugin-manager-import-format" className="plugin-manager-format-select"
                                title={t(`plugin_management_page.import_${importKind}_hint`)}>
                                <span>{t(`plugin_management_page.import_format_${importKind}_short`)}</span>
                                <SvgAsset iconName="chevron-down" size={14}></SvgAsset>
                            </Listbox.Button>
                            <Listbox.Options className="plugin-manager-format-options" data-modal-layer-open="true">
                                {pluginImportKinds.map((kind) => <Listbox.Option key={kind} value={kind}
                                    className="plugin-manager-format-option" title={t(`plugin_management_page.import_${kind}_hint`)}>
                                    {t(`plugin_management_page.import_format_${kind}_short`)}
                                </Listbox.Option>)}
                            </Listbox.Options>
                        </div>
                    </Listbox>
                    <div className="plugin-manager-import-actions">
                        <button type="button" disabled={busy} className="plugin-manager-source-option" onClick={onInstallFromNetwork}>
                            <SvgAsset iconName="link" size={16}></SvgAsset>
                            {t("plugin_management_page.import_source_remote")}
                        </button>
                        <button type="button" disabled={busy} className="plugin-manager-install-button" onClick={() => void onInstallFromLocal()}>
                            <SvgAsset iconName="folder-open" size={16}></SvgAsset>
                            {t("plugin_management_page.import_source_local")}
                        </button>
                    </div>
                </section>

                <div className="plugin-manager-list-toolbar">
                    <div className="plugin-manager-tabs" role="tablist"
                        aria-label={t("plugin_management_page.plugin_types")}
                    >
                        {(["provider", "resolver"] as const).map((kind) => (
                            <button
                                key={kind}
                                id={`plugin-manager-tab-${kind}`}
                                type="button"
                                role="tab"
                                aria-selected={activeKind === kind}
                                aria-controls="plugin-manager-panel"
                                tabIndex={activeKind === kind ? 0 : -1}
                                disabled={busy}
                                onClick={() => {
                                    setActiveKind(kind);
                                    setSelectedHashes(new Set());
                                }}
                                onKeyDown={onTabKeyDown}
                            >
                                <SvgAsset
                                    iconName={kind === "provider" ? "musical-note" : "speaker-wave"}
                                    size={17}
                                ></SvgAsset>
                                <span>{t(kind === "provider"
                                    ? "plugin_management_page.music_plugins"
                                    : "plugin_management_page.resolver_plugins")}</span>
                                <span className="plugin-manager-tab-count">
                                    {kind === "provider"
                                        ? providers.length + retiredPlugins.filter((plugin) => plugin.kind !== "resolver").length
                                        : resolvers.length + retiredPlugins.filter((plugin) => plugin.kind === "resolver").length}
                                </span>
                            </button>
                        ))}
                    </div>
                    {visiblePlugins.length && !batchMode ? <button type="button" className="plugin-manager-batch-toggle"
                        disabled={busy} aria-pressed={batchMode}
                        onClick={() => {
                            setBatchMode(true);
                            setSelectedHashes(new Set());
                        }}>
                        <SvgAsset iconName="playlist" size={15}></SvgAsset>
                        {t("plugin_management_page.batch_mode")}
                    </button> : null}
                </div>
                {batchMode ? <div className="plugin-manager-batch-toolbar">
                    <div className="plugin-manager-batch-selection">
                        <label><input type="checkbox" disabled={busy || !visiblePlugins.length}
                            checked={allSelected}
                            ref={(node) => {
                                if (node) {
                                    node.indeterminate = selectedPlugins.length > 0 && !allSelected;
                                }
                            }}
                            onChange={(event) => setSelectedHashes(new Set(event.target.checked ? visiblePlugins.map((plugin) => plugin.hash) : []))} />
                        {t("plugin_management_page.select_all")}</label>
                        <span>{t("plugin_management_page.selected_count", { count: selectedPlugins.length })}</span>
                    </div>
                    <div className="plugin-manager-batch-actions">
                        <button type="button" className="plugin-manager-batch-update" disabled={busy || !selectedPlugins.some((plugin) => plugin.srcUrl?.trim())}
                            onClick={() => void updateSelection()}>
                            <SvgAsset iconName="arrow-path" size={15}></SvgAsset>
                            {t(busy ? "plugin_management_page.installing" : "plugin_management_page.update_selected")}
                        </button>
                        <button type="button" className="plugin-manager-batch-uninstall" disabled={busy || !selectedPlugins.length}
                            onClick={confirmUninstallSelection}>
                            <SvgAsset iconName="trash" size={15}></SvgAsset>
                            {t("plugin_management_page.uninstall_selected")}
                        </button>
                        <button type="button" className="plugin-manager-batch-exit plugin-manager-batch-toggle" disabled={busy}
                            onClick={() => {
                                setBatchMode(false);
                                setSelectedHashes(new Set());
                            }}>
                            {t("common.cancel")}
                        </button>
                    </div>
                </div> : null}

                <section
                    id="plugin-manager-panel"
                    className="plugin-manager-panel"
                    role="tabpanel"
                    aria-labelledby={`plugin-manager-tab-${activeKind}`}
                    tabIndex={0}
                >
                    <p className="plugin-manager-section-description">
                        {t(activeKind === "provider"
                            ? "plugin_management_page.music_plugins_description"
                            : "plugin_management_page.resolver_plugins_description")}
                    </p>
                    {batchSummary ? <div className="plugin-manager-batch-result" role="status">
                        <p>{batchSummary}</p>
                        {batchErrors.length ? <ul>{batchErrors.map((error, index) => <li key={index}>{error}</li>)}</ul> : null}
                    </div> : null}
                    {visiblePlugins.length ? <PluginTable
                        key={activeKind}
                        plugins={visiblePlugins}
                        allPlugins={plugins}
                        busy={busy}
                        runMutation={runMutation}
                        batchMode={batchMode}
                        selectedHashes={selectedHashes}
                        onSelect={(hash, selected) => setSelectedHashes((previous) => {
                            const next = new Set(previous);
                            if (selected) next.add(hash); else next.delete(hash);
                            return next;
                        })}
                    ></PluginTable> : null}
                    {!hasVisiblePlugins ? <div className="plugin-manager-empty">
                        <SvgAsset
                            iconName={activeKind === "provider" ? "musical-note" : "speaker-wave"}
                            size={28}
                        ></SvgAsset>
                        <h2>{t(activeKind === "provider"
                            ? "plugin_management_page.no_music_plugins"
                            : "plugin_management_page.no_resolver_plugins")}</h2>
                        <p>{t(activeKind === "provider"
                            ? "plugin_management_page.no_music_plugins_hint"
                            : "plugin_management_page.no_resolver_plugins_hint")}</p>
                    </div> : null}
                    <fieldset className="plugin-manager-secondary" disabled={busy}>
                        <RetiredPlugins runMutation={runMutation} plugins={plugins} retiredPlugins={visibleRetiredPlugins}></RetiredPlugins>
                    </fieldset>
                </section>
            </div>
            <PluginLogConsole
                open={logConsoleOpen}
                onClose={closeLogConsole}
            ></PluginLogConsole>
        </div>
    );
}
