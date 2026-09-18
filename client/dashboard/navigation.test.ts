import { afterEach, expect, test, vi } from "vitest";

// `DASHBOARD_BASE` is computed at module load from the injected service base,
// so the global has to be in place before the import — hence the dynamic import
// and `vi.resetModules()` between tests.
async function load(serviceBase: string, href: string) {
  vi.resetModules();
  // deno-lint-ignore no-explicit-any
  (globalThis as any).__SB_SERVICE_BASE__ = serviceBase;
  // deno-lint-ignore no-explicit-any
  (globalThis as any).location = new URL(href);
  return await import("./navigation.ts");
}

const HERE = "http://localhost:3000/.dashboard/users";

afterEach(() => {
  // deno-lint-ignore no-explicit-any
  delete (globalThis as any).location;
  // deno-lint-ignore no-explicit-any
  delete (globalThis as any).__SB_SERVICE_BASE__;
});

test("another Dashboard screen is handled in place", async () => {
  const { isDashboardUrl } = await load("", HERE);
  expect(
    isDashboardUrl(new URL("http://localhost:3000/.dashboard/users/bob")),
  ).toBe(true);
});

test("the Dashboard root itself is handled in place", async () => {
  const { isDashboardUrl } = await load("", HERE);
  expect(isDashboardUrl(new URL("http://localhost:3000/.dashboard"))).toBe(
    true,
  );
  expect(isDashboardUrl(new URL("http://localhost:3000/.dashboard/"))).toBe(
    true,
  );
});

test("a link to a space itself is left to the browser", async () => {
  // The whole point of the spaces list: these URLs leave this app entirely.
  const { isDashboardUrl } = await load("", HERE);
  expect(isDashboardUrl(new URL("http://localhost:3000/notes/"))).toBe(false);
  expect(isDashboardUrl(new URL("http://localhost:3000/"))).toBe(false);
});

test("a path merely starting with the base's text is not a screen", async () => {
  const { isDashboardUrl } = await load("", HERE);
  expect(
    isDashboardUrl(new URL("http://localhost:3000/.dashboard-other/x")),
  ).toBe(false);
});

test("another origin is left to the browser", async () => {
  const { isDashboardUrl } = await load("", HERE);
  expect(
    isDashboardUrl(new URL("https://evil.example.com/.dashboard/users")),
  ).toBe(false);
});

test("service-base Dashboard screens are handled in place", async () => {
  const { isDashboardUrl } = await load(
    "/wiki",
    "http://localhost:3000/wiki/.dashboard/users",
  );
  expect(
    isDashboardUrl(new URL("http://localhost:3000/wiki/.dashboard/users/bob")),
  ).toBe(true);
  // The origin-root path belongs to no Dashboard in a base-prefixed deployment.
  expect(
    isDashboardUrl(new URL("http://localhost:3000/.dashboard/users")),
  ).toBe(false);
});

function anchor(href: string, extra: Partial<HTMLAnchorElement> = {}) {
  return {
    href,
    target: "",
    hasAttribute: () => false,
    ...extra,
  } as unknown as HTMLAnchorElement;
}

function click(extra: Partial<MouseEvent> = {}) {
  return { defaultPrevented: false, button: 0, ...extra } as MouseEvent;
}

test("a plain left-click on an in-app link is intercepted", async () => {
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click(),
      anchor("http://localhost:3000/.dashboard/users/bob"),
    ),
  ).toBe(true);
});

test.each([
  ["metaKey", { metaKey: true }],
  ["ctrlKey", { ctrlKey: true }],
  ["shiftKey", { shiftKey: true }],
  ["altKey", { altKey: true }],
])("a %s-click is left to the browser", async (_name, modifier) => {
  // These are the user asking the browser for a new tab/window; hijacking
  // them would silently break open-in-new-tab on every link in the app.
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click(modifier),
      anchor("http://localhost:3000/.dashboard/users/bob"),
    ),
  ).toBe(false);
});

test("a middle-click is left to the browser", async () => {
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click({ button: 1 }),
      anchor("http://localhost:3000/.dashboard/users/bob"),
    ),
  ).toBe(false);
});

test("an already-handled event is not intercepted again", async () => {
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click({ defaultPrevented: true }),
      anchor("http://localhost:3000/.dashboard/users/bob"),
    ),
  ).toBe(false);
});

test("a link opening in a new tab is left to the browser", async () => {
  // The spaces list renders the binding as target="_blank".
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click(),
      anchor("http://localhost:3000/.dashboard/users/bob", {
        target: "_blank",
      }),
    ),
  ).toBe(false);
});

test("a download link is left to the browser", async () => {
  const { shouldIntercept } = await load("", HERE);
  expect(
    shouldIntercept(
      click(),
      anchor("http://localhost:3000/.dashboard/export", {
        hasAttribute: () => true,
      }),
    ),
  ).toBe(false);
});

test("navigation requires the active draft guard to allow departure", async () => {
  const { setNavigationGuard, canNavigate } = await load("", HERE);
  const release = setNavigationGuard(() => false);
  expect(canNavigate()).toBe(false);
  release();
  expect(canNavigate()).toBe(true);
});
