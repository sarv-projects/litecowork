/**
 * Wave 6C: `NG-P2-B1`/`B2`/`B3` — Tab Lend lease controller, remote cursor
 * viewport clamping, and stable DOM picker selector generator.
 */

export interface TabLendLease {
  leaseId: string;
  tabId: string;
  origin: string;
  grantedAtMs: number;
  expiresAtMs: number;
  readOnly: boolean;
  revoked: boolean;
}

export function isTabLendLeaseActive(lease: TabLendLease, nowMs: number): boolean {
  return !lease.revoked && nowMs >= lease.grantedAtMs && nowMs < lease.expiresAtMs;
}

export function revokeTabLendLease(lease: TabLendLease): TabLendLease {
  return { ...lease, revoked: true };
}

export interface RemoteCursorPoint {
  x: number;
  y: number;
  visible: boolean;
}

/**
 * `NG-P2-B2`: Clamps remote agent cursor coordinates strictly inside the lent
 * viewport bounds so overlays never escape the tab surface.
 */
export function clampRemoteCursor(
  x: number,
  y: number,
  viewportWidth: number,
  viewportHeight: number,
): RemoteCursorPoint {
  const w = Math.max(1, viewportWidth);
  const h = Math.max(1, viewportHeight);
  return {
    x: Math.min(Math.max(0, Math.round(x)), w),
    y: Math.min(Math.max(0, Math.round(y)), h),
    visible: true,
  };
}

export interface DomElementDescriptor {
  tag: string;
  id?: string;
  dataTestId?: string;
  ariaLabel?: string;
  role?: string;
  nthOfType?: number;
}

function escapeAttrValue(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

/**
 * `NG-P2-B3`: Builds a resilient CSS selector preferring `data-testid` >
 * `#id` > `[aria-label]` > `[role]` > tag + `:nth-of-type()`.
 */
export function buildStableDomSelector(el: DomElementDescriptor): string {
  const tag = el.tag.trim().toLowerCase() || "*";
  if (el.dataTestId?.trim()) {
    return `[data-testid="${escapeAttrValue(el.dataTestId.trim())}"]`;
  }
  if (el.id?.trim() && /^[A-Za-z_][A-Za-z0-9_-]*$/.test(el.id.trim())) {
    return `#${el.id.trim()}`;
  }
  if (el.ariaLabel?.trim()) {
    return `${tag}[aria-label="${escapeAttrValue(el.ariaLabel.trim())}"]`;
  }
  if (el.role?.trim()) {
    return `${tag}[role="${escapeAttrValue(el.role.trim())}"]`;
  }
  const index = Math.max(1, Math.floor(el.nthOfType ?? 1));
  return `${tag}:nth-of-type(${index})`;
}
