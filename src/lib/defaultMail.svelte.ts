// Whether email links on this PC open in PeetMail (default_mail.rs).
import { api } from "./api.js";
import { mail } from "./mail.svelte.js";
import { platform } from "./platform.js";

class DefaultMail {
  /** null: it can't be (not installed, or a phone), so there's nothing to offer. */
  is = $state<boolean | null>(null);

  async refresh() {
    this.is = await api.defaultMailApp().catch(() => null);
  }

  /** Linux sets it; Windows opens its own settings, where you choose. */
  async choose() {
    try {
      await api.makeDefaultMailApp();
      if (platform !== "windows") mail.showToast({ text: "Email links now open in PeetMail" });
    } catch (e) {
      mail.showToast({ text: String(e), error: true });
    }
    await this.refresh();
  }
}

export const defaultMail = new DefaultMail();
