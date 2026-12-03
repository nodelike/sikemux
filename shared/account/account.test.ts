import { describe, expect, it } from "vitest";

import { chooseFactor, ssoNext, TRY_AGAIN } from "./account";

const EMAIL = { strategy: "email_code", to: "c***@nodelike.com", emailAddressId: "idn_1" } as const;
const UNSUPPORTED = { signIn: "unsupported sign-in", signUp: "unsupported sign-up" };
const EMPTY_SIGN_IN = { status: null, identifier: null, firstFactorVerification: null, supportedSecondFactors: [] };
const EMPTY_SIGN_UP = { status: null, emailAddress: null, missingFields: [], unverifiedFields: [] };

describe("chooseFactor", () => {
    it("takes the password when the account has one", () => {
        expect(chooseFactor([{ strategy: "email_code", emailAddressId: "idn_1" }, { strategy: "password" }])).toEqual({ strategy: "password" });
    });

    it("sends a code to the email for an account signed in with Google or GitHub", () => {
        expect(chooseFactor([{ strategy: "email_code", emailAddressId: "idn_1", safeIdentifier: "c***@nodelike.com" }])).toEqual(EMAIL);
    });

    it("has nothing to offer without either", () => {
        expect(chooseFactor([{ strategy: "passkey" }])).toBeUndefined();
    });
});

describe("ssoNext", () => {
    it("sends an email verification code when SSO sign-up leaves only the email unverified", () => {
        expect(
            ssoNext(
                "signUp",
                {
                    signIn: EMPTY_SIGN_IN,
                    signUp: {
                        status: "missing_requirements",
                        emailAddress: "person@example.com",
                        missingFields: [],
                        unverifiedFields: ["email_address"],
                        verifications: { emailAddress: { status: "unverified", strategy: null } },
                    },
                },
                UNSUPPORTED,
            ),
        ).toEqual({ kind: "code", purpose: "verify", email: "person@example.com", send: true });
    });

    it("reuses an in-flight email code after a reload without sending a second one", () => {
        expect(
            ssoNext(
                "signUp",
                {
                    signIn: EMPTY_SIGN_IN,
                    signUp: {
                        status: "missing_requirements",
                        emailAddress: "person@example.com",
                        missingFields: [],
                        unverifiedFields: ["email_address"],
                        verifications: { emailAddress: { status: "unverified", strategy: "email_code" } },
                    },
                },
                UNSUPPORTED,
            ),
        ).toEqual({ kind: "code", purpose: "verify", email: "person@example.com", send: false });
    });

    it("surfaces Clerk errors when SSO transfer fails instead of silently bouncing", () => {
        expect(
            ssoNext(
                "signUp",
                {
                    signIn: EMPTY_SIGN_IN,
                    signUp: EMPTY_SIGN_UP,
                    signUpErrors: { fields: { emailAddress: { longMessage: "That email address is taken." } } },
                },
                UNSUPPORTED,
            ),
        ).toEqual({ kind: "fail", message: "That email address is taken." });
    });

    it("sends an email second-factor code when SSO sign-in needs one", () => {
        expect(
            ssoNext(
                "signIn",
                {
                    signIn: {
                        status: "needs_second_factor",
                        identifier: null,
                        supportedSecondFactors: [{ strategy: "email_code", safeIdentifier: "p***@example.com" }],
                    },
                    signUp: EMPTY_SIGN_UP,
                },
                UNSUPPORTED,
            ),
        ).toEqual({ kind: "code", purpose: "trust", email: "p***@example.com", send: true });
    });

    it("reports the provider verification error when SSO sign-in fails", () => {
        expect(
            ssoNext(
                "signIn",
                {
                    signIn: {
                        status: "needs_first_factor",
                        identifier: null,
                        firstFactorVerification: { error: { longMessage: "Access was denied by the provider." } },
                    },
                    signUp: EMPTY_SIGN_UP,
                },
                UNSUPPORTED,
            ),
        ).toEqual({ kind: "fail", message: "Access was denied by the provider." });
    });

    it("falls back to TRY_AGAIN when no details are present", () => {
        expect(ssoNext("signIn", { signIn: EMPTY_SIGN_IN, signUp: EMPTY_SIGN_UP }, UNSUPPORTED)).toEqual({
            kind: "fail",
            message: TRY_AGAIN,
        });
    });
});
