import type { Device, DeviceRegistration } from "@sikemux/protocol";
import { sql, type Kysely, type Selectable, type Transaction } from "kysely";

import { audit } from "../audit.ts";
import {
  appHostOf,
  checkStanding,
  holdStanding,
  MAC_SIGN_IN_CODE_MS,
  type Identity,
} from "../auth.ts";
import type { Tables } from "../db.ts";
import { appendEvent } from "../events/log.ts";
import type { ServerExtension } from "../extension.ts";
import { ApiFailure, badRequest, forbidden, unauthorized } from "../http.ts";
import { proveKey } from "./challenge.ts";
import { removeDevice } from "./removal.ts";
import { registrationMessage } from "./signature.ts";

export function toDevice(row: Selectable<Tables["devices"]>): Device {
  const device: Device = {
    key: row.key,
    role: row.role,
    name: row.name,
    platform: row.platform,
    createdAt: row.created_at.toISOString(),
    lastSeenAt: row.last_seen_at?.toISOString() ?? null,
  };
  if (row.channel) device.channel = row.channel;
  return device;
}

/**
 * Who is registering: the account, how it signed in, and a phone's Clerk session. A host signs in
 * to add the app on it as a client, which then joins the account's other hosts as a phone does.
 */
interface Registrant {
  userId: string;
  via: Identity["via"] | "code";
  /** The Clerk session behind the registration: the caller's, or the one that approved a host's code. */
  sessionId?: string | undefined;
  /** When the Mac sign-in behind it was made: the Mac's own, or, for a code, the approving host's. */
  issuedAt?: Date | undefined;
  /** The host that signed the request, when one did. */
  deviceKey?: string | undefined;
  /** Whether the nonce is a challenge the API issued for a Mac's browser sign-in. */
  macSignIn?: boolean;
}

/**
 * Adds a device to the account, or updates it, once its signature over the account's challenge
 * proves it holds its key. Every way a device joins an account comes through here.
 */
export async function registerDevice(
  db: Kysely<Tables>,
  { userId, via, sessionId, issuedAt, deviceKey, macSignIn }: Registrant,
  registration: DeviceRegistration,
  extension?: ServerExtension,
  options?: { appOrigin?: string | undefined },
): Promise<{ row: Selectable<Tables["devices"]>; added: boolean }> {
  if (via === "host" && registration.role !== "client")
    throw forbidden("A host may add only its own app to the account.");
  if (via === "session" && registration.role === "host")
    throw forbidden(
      "A computer joins the account only by signing in to Sikemux on it.",
    );
  if (registration.platform === "web" && registration.role !== "client")
    throw badRequest("A browser joins hosts only as a client.");
  if (registration.handsOnly && registration.role !== "client")
    throw badRequest("Only a client is registered as hands only.");
  if (
    (registration.replaces?.length || registration.installationId) &&
    registration.role !== "client"
  ) {
    throw badRequest("Only a client can replace an earlier device.");
  }
  if ((registration.role === "host") !== (registration.channel !== undefined)) {
    throw badRequest("Hosts say which channel they run; clients do not.");
  }
  const name = registration.name.trim();
  if (!name) throw badRequest("The device needs a name.");

  await proveKey(
    db,
    userId,
    {
      nonce: registration.nonce,
      key: registration.key,
      message: registrationMessage(
        registration.nonce,
        userId,
        registration.key,
      ),
      signature: registration.signature,
    },
    { macSignIn },
  );

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, userId, { appOrigin: options?.appOrigin });
    const signInSession =
      via === "host"
        ? (await signInOf(trx, userId, deviceKey)).session
        : (sessionId ?? null);
    const macSignedInAt =
      via === "mac" || via === "code" ? issuedAt : undefined;
    await checkStanding(
      trx,
      {
        userId,
        via: via === "code" ? "session" : via,
        sessionId: signInSession ?? undefined,
        issuedAt,
        macSignedInAt,
      },
      { appOrigin: options?.appOrigin },
    );
    const installationId =
      registration.role === "client"
        ? (registration.installationId ?? null)
        : null;
    if (installationId) {
      await sql`select pg_advisory_xact_lock(hashtext('devices:install'), hashtext(${`${userId}:${registration.platform}:${installationId}`}))`.execute(
        trx,
      );
    }
    // FOR UPDATE locks nothing before the row exists, so serialize concurrent inserts for one key.
    await sql`select pg_advisory_xact_lock(hashtext('devices'), hashtext(${registration.key}))`.execute(
      trx,
    );
    const existing = await trx
      .selectFrom("devices")
      .selectAll()
      .where("key", "=", registration.key)
      .forUpdate()
      .executeTakeFirst();
    if (existing && existing.user_id !== userId) {
      throw new ApiFailure(
        409,
        "conflict",
        "This device is registered to another account.",
      );
    }
    if (
      existing &&
      via === "host" &&
      existing.registered_by !== (deviceKey ?? null)
    ) {
      throw new ApiFailure(
        409,
        "conflict",
        "This device was added to the account another way.",
      );
    }
    if (existing && existing.role !== registration.role) {
      throw new ApiFailure(
        409,
        "conflict",
        `This device is already registered as a ${existing.role}.`,
      );
    }
    if (!existing && via === "mac") {
      const removed = await trx
        .selectFrom("removed_devices")
        .select("reason")
        .where("key", "=", registration.key)
        .where("user_id", "=", userId)
        .where("role", "=", "host")
        .executeTakeFirst();
      if (removed?.reason === "removed")
        throw forbidden(
          `This host was removed from your account, so it cannot add itself back. Run \`sikemux login\` on it and enter the code it shows at ${appHostOf(options?.appOrigin)}/host or in Sikemux on your phone.`,
        );
    }
    const replaces =
      registration.role === "client"
        ? [...new Set(registration.replaces ?? [])].filter(
            (priorKey) => priorKey !== registration.key,
          )
        : [];
    const nextInstallationId =
      registration.role === "client"
        ? (installationId ?? existing?.installation_id ?? null)
        : null;
    if (
      registration.role === "client" &&
      via === "session" &&
      (replaces.length > 0 || nextInstallationId !== null)
    ) {
      const stale = await trx
        .selectFrom("devices")
        .select("key")
        .where("user_id", "=", userId)
        .where("role", "=", "client")
        .where("platform", "=", registration.platform)
        .where("registered_by", "is", null)
        .where("key", "<>", registration.key)
        .where((eb) => {
          const matches = [];
          if (replaces.length > 0) matches.push(eb("key", "in", replaces));
          if (nextInstallationId !== null)
            matches.push(eb("installation_id", "=", nextInstallationId));
          return eb.or(matches);
        })
        .orderBy("key")
        .forUpdate()
        .execute();
      for (const prior of stale) {
        await removeDevice(trx, {
          userId,
          key: prior.key,
          reason: "signed_out",
          actor: `user:${userId}`,
          detail: { via, replacedBy: registration.key },
          endsSession: false,
        });
      }
    }
    const fields = {
      // Signing in again keeps the name the account has, which the person may have chosen.
      name: existing?.name ?? name,
      platform: registration.platform,
      channel: registration.channel ?? null,
      hands_only: Boolean(existing?.hands_only || registration.handsOnly),
      installation_id: nextInstallationId,
      clerk_session_id:
        registration.role === "client" ? (sessionId ?? null) : null,
      ...(existing
        ? {}
        : {
            sign_in_session: signInSession,
            mac_signed_in_at: macSignedInAt ?? null,
          }),
    };
    const eventId = await appendEvent(trx, {
      userId,
      type: existing ? "device.changed" : "device.added",
      subject: registration.key,
      subjectRole: registration.role,
    });
    const row = existing
      ? await trx
          .updateTable("devices")
          .set({ ...fields, updated_at: sql<Date>`now()` })
          .where("key", "=", registration.key)
          .returningAll()
          .executeTakeFirstOrThrow()
      : await trx
          .insertInto("devices")
          .values({
            key: registration.key,
            user_id: userId,
            role: registration.role,
            acked_event_id: eventId,
            registered_by: via === "host" ? (deviceKey ?? null) : null,
            ...fields,
          })
          .returningAll()
          .executeTakeFirstOrThrow();
    if (!existing) {
      await trx
        .insertInto("ended_sessions")
        .columns([
          "session_id",
          "user_id",
          "made_at",
          "ended_at",
          "clerk_retry_at",
          "cause",
        ])
        .expression(
          trx
            .selectFrom("removed_devices")
            .select([
              "clerk_session_id",
              "user_id",
              sql<Date>`now()`.as("made_at"),
              "clerk_revoked_at",
              sql<Date>`now()`.as("clerk_retry_at"),
              sql<"device_removed">`'device_removed'`.as("cause"),
            ])
            .where("key", "=", registration.key)
            .where("reason", "=", "removed")
            .where("clerk_session_id", "is not", null)
            .where((eb) =>
              eb.or([
                eb.and([
                  eb("clerk_revoked_at", "is", null),
                  eb("clerk_retry_at", "is not", null),
                ]),
                eb(
                  "clerk_revoked_at",
                  ">",
                  sql<Date>`now() - ${`${MAC_SIGN_IN_CODE_MS} milliseconds`}::interval`,
                ),
              ]),
            ),
        )
        .onConflict((conflict) => conflict.column("session_id").doNothing())
        .execute();
      await trx
        .deleteFrom("removed_devices")
        .where("key", "=", registration.key)
        .execute();
    }
    await extension?.onDeviceRegister?.(trx, {
      userId,
      key: row.key,
      role: row.role,
      name: row.name,
      platform: row.platform,
      channel: row.channel,
      via,
      added: !existing,
    });
    if (!existing && registration.role === "host") {
      await extension?.onHostRegistered?.(trx, userId, registration.key);
    }
    await audit(trx, {
      userId,
      actor: `user:${userId}`,
      action: existing ? "device.updated" : "device.registered",
      subject: registration.key,
      detail: {
        role: row.role,
        name: row.name,
        platform: row.platform,
        via,
      },
    });
    return { row, added: !existing };
  });
}

/**
 * The Clerk session or Mac sign-in that put the host signing as `key` on the account, which also
 * stands behind what it adds. Read under `holdStanding`, so a host the strip just removed is refused.
 */
export async function signInOf(
  trx: Transaction<Tables>,
  userId: string,
  key: string | undefined,
): Promise<{ session: string | null; macSignedInAt: Date | null }> {
  const row = key
    ? await trx
        .selectFrom("devices")
        .select(["sign_in_session", "mac_signed_in_at"])
        .where("key", "=", key)
        .where("user_id", "=", userId)
        .executeTakeFirst()
    : undefined;
  if (!row) throw unauthorized("This host is not on an account.");
  return {
    session: row.sign_in_session,
    macSignedInAt: row.mac_signed_in_at,
  };
}
