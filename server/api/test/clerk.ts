import {
  ClerkRefusal,
  type ClerkBackend,
  type DemoAccount,
  type SignIns,
  type SignUp,
} from "../src/account/clerk.ts";

/** Clerk's Backend API as the tests want it to answer: done, or failing until told otherwise. */
export class FakeClerk implements ClerkBackend {
  readonly deleted: string[] = [];
  readonly addedEmails: { userId: string; email: string }[] = [];
  readonly revoked: string[] = [];
  readonly appleTokens = new Map<string, string[]>();
  readonly signUps = new Map<string, SignUp>();
  failing = false;

  async deleteUser(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    this.deleted.push(userId);
    this.users.delete(userId);
    this.signUps.delete(userId);
  }

  async profile() {
    if (this.failing) throw new Error("Clerk answered 500");
    return { email: null, name: null, imageUrl: null };
  }

  /** Stands in for an address, so no email-shaped text is in the tests. */
  async verifiedEmail(userId: string): Promise<string | null> {
    if (this.failing) throw new Error("Clerk answered 500");
    return `verified address of ${userId}`;
  }

  async verifiedDomains(): Promise<string[]> {
    if (this.failing) throw new Error("Clerk answered 500");
    return [];
  }

  async signUp(userId: string): Promise<SignUp | null> {
    if (this.failing) throw new Error("Clerk answered 500");
    return (
      this.signUps.get(userId) ?? {
        createdAt: new Date(0),
        email: null,
        addresses: [],
      }
    );
  }

  async people(userIds: string[]) {
    if (this.failing) throw new Error("Clerk answered 500");
    return new Map(
      userIds.map((id) => [id, { name: `Person ${id}`, imageUrl: null }]),
    );
  }

  async revokeSession(sessionId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    this.revoked.push(sessionId);
  }

  async sessionOver(sessionId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    const known = [...this.userSessions.values()]
      .flat()
      .some((session) => session.id === sessionId);
    return !known || this.revoked.includes(sessionId);
  }

  readonly userSessions = new Map<string, { id: string; createdAt: Date }[]>();

  async sessions(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    return (this.userSessions.get(userId) ?? []).map((session) => ({
      ...session,
      live: !this.revoked.includes(session.id),
    }));
  }

  async appleAccessTokens(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    return this.appleTokens.get(userId) ?? [];
  }

  readonly users = new Map<string, SignIns>();

  async signIns(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    const user = this.users.get(userId);
    return user ? structuredClone(user) : null;
  }

  async setPrimaryAddress(userId: string, addressId: string) {
    const user = this.users.get(userId);
    if (user) user.primaryAddressId = addressId;
  }

  async addVerifiedEmail(userId: string, email: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    const normalized = email.trim().toLowerCase();
    for (const [otherId, other] of this.users) {
      if (
        otherId !== userId &&
        other.addresses.some(
          (address) => address.email.trim().toLowerCase() === normalized,
        )
      )
        throw new ClerkRefusal(
          "Clerk answered 422 to POST /v1/email_addresses",
        );
    }
    for (const [otherId, signUp] of this.signUps) {
      if (
        otherId !== userId &&
        signUp.addresses.some(
          (address) => address.email.trim().toLowerCase() === normalized,
        )
      )
        throw new ClerkRefusal(
          "Clerk answered 422 to POST /v1/email_addresses",
        );
    }
    this.addedEmails.push({ userId, email: normalized });
    const now = new Date();
    const user = this.users.get(userId);
    if (user) {
      const existing = user.addresses.find(
        (address) => address.email.trim().toLowerCase() === normalized,
      );
      if (existing) {
        existing.verified = true;
        existing.signsIn = true;
      } else {
        user.addresses.push({
          id: `idn_added_${user.addresses.length + 1}`,
          email: normalized,
          signsIn: true,
          verified: true,
          addedAt: now,
        });
      }
    }
    const signUp = this.signUps.get(userId);
    if (signUp) {
      const existing = signUp.addresses.find(
        (address) => address.email.trim().toLowerCase() === normalized,
      );
      if (existing) existing.verified = true;
      else
        signUp.addresses.push({
          email: normalized,
          verified: true,
          addedAt: now,
        });
    }
  }

  async removeAddress(addressId: string) {
    for (const user of this.users.values())
      user.addresses = user.addresses.filter((a) => a.id !== addressId);
  }

  async removeExternalAccount(userId: string, accountId: string) {
    const user = this.users.get(userId);
    if (user)
      user.externalAccounts = user.externalAccounts.filter(
        (a) => a.id !== accountId,
      );
  }

  async removePhone(phoneId: string) {
    for (const user of this.users.values())
      user.phones = user.phones.filter((phone) => phone.id !== phoneId);
  }

  async removeWallet(userId: string, walletId: string) {
    const user = this.users.get(userId);
    if (user) user.wallets = user.wallets.filter((w) => w.id !== walletId);
  }

  async replacePassword(userId: string) {
    const user = this.users.get(userId);
    if (user) user.passwordSetAt = new Date(Date.now() + 1);
  }

  /** The users marked as the demo account, and each user's password. */
  readonly demos = new Map<string, DemoAccount>();
  readonly passwords = new Map<string, string>();
  readonly signInTokens: string[] = [];

  async demoAccount(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    return this.demos.get(userId) ?? null;
  }

  async passwordMatches(userId: string, password: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    return this.passwords.get(userId) === password;
  }

  async signInToken(userId: string) {
    if (this.failing) throw new Error("Clerk answered 500");
    const token = `sign-in token ${this.signInTokens.length} for ${userId}`;
    this.signInTokens.push(token);
    return token;
  }
}
