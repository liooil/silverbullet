/**
 * Deployment base path for service-level surfaces (Dashboard, central auth).
 * Injected by the server into every HTML shell; empty when the service is
 * served from the origin root (upstream default).
 */
export function serviceBase(): string {
  const value = (globalThis as { __SB_SERVICE_BASE__?: unknown })
    .__SB_SERVICE_BASE__;
  return typeof value === "string" ? value.replace(/\/+$/, "") : "";
}

/** Prefix a root-absolute service path with the configured base path. */
export function servicePath(path: string): string {
  return `${serviceBase()}${path}`;
}
