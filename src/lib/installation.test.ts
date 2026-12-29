import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api";
import { installation } from "./installation.svelte";

vi.mock("./api", () => ({ api: { desktopInstallation: vi.fn(), changeDesktopInstallation: vi.fn() } }));
vi.mock("./mail.svelte", () => ({ mail: {} }));
vi.mock("./updates.svelte", () => ({ updates: {} }));

afterEach(() => vi.unstubAllGlobals());

it("offers integration once and lets portable users opt in later", async () => {
  const store = new Map();
  vi.stubGlobal("localStorage", { getItem: store.get.bind(store), setItem: store.set.bind(store) });
  vi.mocked(api.desktopInstallation).mockResolvedValue("portable");
  await installation.init();
  expect(installation.open).toBe(true);
  installation.dismiss();
  await installation.init();
  expect(installation.open).toBe(false);
  installation.show();
  vi.mocked(api.changeDesktopInstallation).mockRejectedValue("Disk full");
  await installation.confirm();
  expect(api.changeDesktopInstallation).toHaveBeenCalledWith(false);
  expect(installation.error).toBe("Disk full");
  expect(installation.busy).toBe(false);
  installation.dismiss();
});

it("only removes an installed copy after confirmation", async () => {
  vi.clearAllMocks();
  vi.mocked(api.desktopInstallation).mockResolvedValue("installed");
  await installation.init();
  await installation.confirm();
  expect(api.changeDesktopInstallation).not.toHaveBeenCalled();
  installation.show();
  await installation.confirm();
  expect(api.changeDesktopInstallation).toHaveBeenCalledWith(true);
});
