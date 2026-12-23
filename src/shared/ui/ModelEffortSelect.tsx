import { useEffect } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useModelCatalog } from "@/shared/hooks/useModelCatalog";
import { RefreshIcon } from "@/shared/ui/Icons";
import { Select, type SelectOption } from "@/shared/ui/Select";

interface ModelEffortSelectProps {
  provider: string;
  model: string;
  effort: string;
  onModelChange: (model: string) => void;
  onEffortChange: (effort: string) => void;
}

export const ModelEffortSelect: React.FC<ModelEffortSelectProps> = ({
  provider,
  model,
  effort,
  onModelChange,
  onEffortChange,
}) => {
  const { t } = useTranslation("common");
  const toast = useAppStore((s) => s.toast);
  const providers = useAppStore((s) => s.providers);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const setTab = useAppStore((s) => s.setTab);
  const closeModal = useAppStore((s) => s.closeModal);
  const providerInfo = providers.find((p) => p.id === provider);
  const capabilities = providerInfo?.capabilities;
  const usesManagedModels = capabilities?.uses_managed_models ?? false;
  const cacheCatalog = capabilities?.cache_model_catalog ?? true;
  const { catalog, loading, refresh } = useModelCatalog(provider, cacheCatalog);

  useEffect(() => {
    if (usesManagedModels && !localRuntime) {
      void refreshLocalRuntime();
    }
  }, [usesManagedModels, localRuntime, refreshLocalRuntime]);

  const models = catalog?.models || [];
  const selectedModelObj = models.find((m) => m.id === model || m.label === model);
  const availableEfforts =
    selectedModelObj?.efforts.length
      ? selectedModelObj.efforts
      : catalog?.fallback_efforts || ["low", "medium", "high", "xhigh"];

  const effortLabel = (key: string): string => {
    const k = key.toLowerCase();
    const map: Record<string, string> = {
      none: t("effort.none"),
      low: t("effort.low"),
      medium: t("effort.medium"),
      high: t("effort.high"),
      xhigh: t("effort.xhigh"),
      max: t("effort.max"),
      ultra: t("effort.ultra"),
    };
    return map[k] || key;
  };

  const defaultModelDisplay =
    (catalog?.default_model &&
      models.find((m) => m.id === catalog.default_model)?.label) ||
    catalog?.default_model ||
    "";

  const defaultModelText = defaultModelDisplay
    ? t("model.followDefaultWith", { name: defaultModelDisplay })
    : t("model.followDefault");

  const defaultEffortText = catalog?.default_effort
    ? t("model.followDefaultWith", { name: effortLabel(catalog.default_effort) })
    : t("effort.default");

  const hasCustomModel = Boolean(model) && !models.some((m) => m.id === model);
  const showEffort = capabilities?.supports_reasoning_effort ?? true;

  const goToLocalDownload = () => {
    closeModal();
    setTab("settings");
  };

  const isManagedModelInstalled = (id: string): boolean => {
    if (!usesManagedModels) return true;
    const found = localRuntime?.models.find((m) => m.id === id);
    return Boolean(localRuntime?.engine_installed && found?.installed);
  };

  const hasAnyManagedModelInstalled =
    !usesManagedModels ||
    Boolean(localRuntime?.engine_installed && localRuntime.models.some((m) => m.installed));

  const modelOptions: SelectOption[] = [
    {
      value: "",
      label: defaultModelText,
      disabled: !hasAnyManagedModelInstalled,
      ...(hasAnyManagedModelInstalled
        ? {}
        : {
            description: t("model.notDownloaded"),
            actionLabel: t("model.goDownload"),
            onAction: goToLocalDownload,
          }),
    },
    ...(hasCustomModel ? [{ value: model, label: model }] : []),
    ...models.map<SelectOption>((m) => {
      const installed = isManagedModelInstalled(m.id);
      if (!installed) {
        return {
          value: m.id,
          label: m.label,
          description: t("model.notDownloaded"),
          disabled: true,
          actionLabel: t("model.goDownload"),
          onAction: goToLocalDownload,
        };
      }
      return {
        value: m.id,
        label: m.label,
      };
    }),
  ];

  return (
    <div className={showEffort ? "field-row" : undefined}>
      <div className="field">
        <label className="field-label-text">{t("model.modelLabel")}</label>
        <div className="select-with-action">
          <Select
            value={model}
            onChange={onModelChange}
            disabled={loading}
            options={modelOptions}
          />
          <button
            type="button"
            className="refresh-icon-btn"
            title={t("model.refreshTitle")}
            disabled={loading}
            onClick={async () => {
              await refresh();
              if (usesManagedModels) {
                await refreshLocalRuntime();
              }
              toast(t("model.refreshed"));
            }}
          >
            <RefreshIcon size={15} />
          </button>
        </div>
      </div>

      {showEffort && (
        <div className="field">
          <label className="field-label-text">{t("model.effortLabel")}</label>
          <Select
            value={effort}
            onChange={onEffortChange}
            options={[
              { value: "", label: defaultEffortText },
              ...availableEfforts.map((ef) => ({
                value: ef,
                label: effortLabel(ef),
              })),
            ]}
          />
        </div>
      )}
    </div>
  );
};
