import { useSyncExternalStore } from "react";
import { dismissInstall, install, installOffer, onInstallOffer } from "./install.ts";
import { useT } from "./useT.ts";

export function InstallBanner() {
  const t = useT();
  const offer = useSyncExternalStore(onInstallOffer, installOffer, () => null);
  if (!offer) return null;
  return (
    <div className="banner version-banner install-banner" role="status">
      <span>{t("install_prompt")}</span>
      <span className="banner-actions">
        <button className="primary" onClick={install}>{t("install")}</button>
        <button onClick={dismissInstall}>{t("version_dismiss")}</button>
      </span>
    </div>
  );
}
