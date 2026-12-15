import { createHmac } from "node:crypto";

/** The keyed hash a proven work address is kept as, so the address itself is never stored. */
export function addressHash(key: Buffer, address: string): Buffer {
  return createHmac("sha256", key)
    .update(address.trim().toLowerCase())
    .digest();
}

const withoutStanding = new Set<string>();

/** The store reviewers' demo account's addresses, whose password is shared, so they give no standing. */
export function giveNoStanding(addresses: readonly string[]) {
  withoutStanding.clear();
  for (const address of addresses)
    withoutStanding.add(address.trim().toLowerCase());
}

/**
 * The domain an address gives standing at, or null. Clerk's test mode verifies any `+clerk_test`
 * address with a fixed code and sends no mail, so one proves nothing about its domain; nor does
 * the demo account's.
 */
export function domainOf(address: string): string | null {
  const at = address.lastIndexOf("@");
  return at > 0 &&
    !/clerk_test/iu.test(address) &&
    !withoutStanding.has(address.trim().toLowerCase())
    ? address
        .slice(at + 1)
        .trim()
        .toLowerCase()
    : null;
}
