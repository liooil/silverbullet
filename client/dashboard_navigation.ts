import { serviceBase, servicePath } from "./service_base.ts";

export type LogoutRoute = {
  endpoint: string;
  method: "GET" | "POST";
  destination: string;
};

async function primaryUrl(fetchFn: typeof fetch): Promise<string | undefined> {
  try {
    const response = await fetchFn(servicePath("/.auth/central/public"));
    if (!response.ok) return;
    const { primaryUrl } = await response.json();
    if (typeof primaryUrl !== "string") return;
    const url = new URL(primaryUrl);
    if (["https:", "http:"].includes(url.protocol) && url.origin === primaryUrl)
      return primaryUrl;
  } catch {}
}

export async function dashboardUrl(
  path = "",
  fetchFn: typeof fetch = fetch,
): Promise<string> {
  return `${(await primaryUrl(fetchFn)) ?? ""}${serviceBase()}/.dashboard${path}`;
}

export async function dashboardSessionRoutes(
  fetchFn: typeof fetch = fetch,
): Promise<{
  profile: string;
  logout: LogoutRoute;
}> {
  return (await primaryUrl(fetchFn))
    ? {
        profile: servicePath("/.auth/central/profile"),
        logout: {
          endpoint: servicePath("/.auth/central/logout"),
          method: "POST",
          destination: servicePath("/.auth/central/signed-out"),
        },
      }
    : {
        profile: servicePath("/.dashboard/api/profile"),
        logout: {
          endpoint: servicePath("/.dashboard/api/logout"),
          method: "GET",
          destination: servicePath("/.dashboard/login?signedOut=true"),
        },
      };
}
