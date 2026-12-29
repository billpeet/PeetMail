import { api } from "./api";
import { mail } from "./mail.svelte";
import { updates } from "./updates.svelte";

const portableKey = "peetmail.portable";

class Installation {
  mode = $state<Awaited<ReturnType<typeof api.desktopInstallation>>>(null);
  open = $state(false);
  busy = $state(false);
  error = $state("");

  async init() {
    this.mode = await api.desktopInstallation();
    if (this.mode === "portable" && !localStorage.getItem(portableKey)) this.show();
  }

  show() {
    this.error = "";
    this.open = true;
  }

  dismiss() {
    if (this.busy) return;
    this.open = false;
    if (this.mode === "portable") localStorage.setItem(portableKey, "1");
  }

  async confirm() {
    if (this.busy || !this.open || (this.mode !== "portable" && this.mode !== "installed")) return;
    if (mail.composer || updates.installing) {
      this.error = "Finish your draft or update before closing PeetMail.";
      return;
    }
    this.busy = true;
    try {
      await api.changeDesktopInstallation(this.mode === "installed");
    } catch (e) {
      this.error = String(e);
      this.busy = false;
    }
  }
}

export const installation = new Installation();
