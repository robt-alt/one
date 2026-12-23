import i18n from "@/i18n";
import type { BackgroundTaskItem, TaskSource, TaskStatus } from "@/features/tasks/types";

/**
 * Collects background CLI provider installations (`npm --prefix`) driven by `ProviderSetupService`.
 */
export const providerInstallTaskSource: TaskSource = {
  id: "provider_install",
  category: "install",
  collect(snapshot, actions) {
    const items: BackgroundTaskItem[] = [];
    const providerById = new Map(snapshot.providers.map((p) => [p.id, p]));

    for (const [providerId, st] of Object.entries(snapshot.providerInstallStates)) {
      if (!st || st.status === "idle") continue;

      const prov = providerById.get(providerId);
      const label = prov?.label || providerId;
      const isUninstall = st.action === "uninstall";
      const status: TaskStatus =
        st.status === "running"
          ? "running"
          : st.status === "done"
            ? "done"
            : "error";

      let subtitle = "";
      if (status === "running") {
        if (isUninstall) {
          subtitle = i18n.t("common:tasks.uninstallingCli");
        } else {
          const lastLog = [...st.logs].reverse().find((l) => l.trim().length > 0);
          subtitle = lastLog || st.step || i18n.t("common:tasks.installingCli");
        }
      } else if (status === "done") {
        subtitle = isUninstall
          ? i18n.t("common:tasks.uninstallComplete")
          : i18n.t("common:tasks.installComplete");
      } else if (st.error_code && i18n.exists(`errors:${st.error_code}`)) {
        subtitle = String(
          i18n.t(`errors:${st.error_code}` as never, {
            package: prov?.install_spec?.npm_package || providerId,
            cli: prov?.cli || providerId,
            provider: label,
            detail: st.error || "",
          } as never)
        );
      } else {
        subtitle =
          st.error ||
          (isUninstall
            ? i18n.t("common:tasks.uninstallFailed")
            : i18n.t("common:tasks.installFailed"));
      }

      items.push({
        id: `install:${providerId}`,
        sourceId: "provider_install",
        category: "install",
        title: isUninstall
          ? i18n.t("common:tasks.uninstallTitle", { name: label })
          : i18n.t("common:tasks.installTitle", { name: label }),
        subtitle,
        status,
        progress: status === "done" ? 100 : undefined,
        startedAt: snapshot.providerInstallStartedAt[providerId],
        icon: prov?.default_emoji || "📦",
        onLocate: () => actions.openProviderSetup(providerId),
        locateLabel: i18n.t("common:tasks.viewDetails"),
        onDismiss:
          status !== "running" ? () => actions.dismissProviderInstall(providerId) : undefined,
      });
    }

    return items;
  },
};
