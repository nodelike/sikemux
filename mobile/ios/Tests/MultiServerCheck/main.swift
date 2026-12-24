import Foundation

@main
struct MultiServerCheck {
    static func main() throws {
        try checkServerIdAndInvites()
        try checkAuthConfigDecoding()
        try checkOidcPkceAndSessionDecoder()
        print("ok")
    }

    private static func expect(_ condition: @autoclosure () -> Bool, _ message: String) {
        if !condition() {
            fputs("FAIL: \(message)\n", stderr)
            exit(1)
        }
    }

    private static func checkServerIdAndInvites() throws {
        expect(
            ServerId.canonicalOrigin("HTTPS://SIKEMUX.FERNHILL.EXAMPLE:443/") == "https://sikemux.fernhill.example",
            "canonicalOrigin normalizes uppercase, default port, and trailing slash"
        )
        expect(
            ServerId.canonicalOrigin("https://sikemux.fernhill.example:8443/")
                == "https://sikemux.fernhill.example:8443",
            "canonicalOrigin keeps custom port"
        )
        expect(
            ServerId.canonicalOrigin("http://localhost:8787/") == "http://localhost:8787",
            "canonicalOrigin allows loopback http"
        )
        expect(ServerId.canonicalOrigin("http://sikemux.fernhill.example") == nil, "rejects non-loopback http")
        expect(ServerId.canonicalOrigin("javascript:alert(1)") == nil, "rejects javascript scheme")
        expect(ServerId.canonicalOrigin("file:///etc/passwd") == nil, "rejects file scheme")
        expect(ServerId.canonicalOrigin("https://u:p@sikemux.fernhill.example") == nil, "rejects credentials")
        expect(ServerId.canonicalOrigin("https://sikemux.fernhill.example/path") == nil, "rejects paths")

        expect(ServerId.fromOrigin("https://api.sikemux.com") == .cloud, "default origin maps to .cloud")
        let fernhill = ServerId.fromOrigin("https://sikemux.fernhill.example")
        expect(fernhill != nil && !fernhill!.isCloud, "self-hosted origin is non-cloud")
        expect(
            fernhill!.rawValue.hasPrefix("srv_") && fernhill!.rawValue.count == 20,
            "self-hosted ServerId is srv_<16hex>"
        )
        expect(fernhill == ServerId.fromOrigin("HTTPS://SIKEMUX.FERNHILL.EXAMPLE/"), "ServerId is deterministic")

        let invite = ServerInviteLink.parse(
            "sikemux://server?url=https%3A%2F%2Fsikemux.fernhill.example%2F&name=Fernhill%20EE"
        )
        expect(invite?.origin == "https://sikemux.fernhill.example", "invite parses origin")
        expect(invite?.suggestedName == "Fernhill EE", "invite parses name")
        expect(invite?.serverId == fernhill, "invite derives matching ServerId")
        expect(ServerInviteLink.parse("sikemux://server?url=javascript%3Aalert(1)") == nil, "invite rejects js")
        expect(
            ServerInviteLink.parse("sikemux://server?url=http%3A%2F%2Fsikemux.fernhill.example") == nil,
            "invite rejects http"
        )

        let shareURL = URL(string: "sikemux://share/abc?server=https%3A%2F%2Fsikemux.fernhill.example%2F")!
        expect(
            ServerInviteLink.extractServerOrigin(from: shareURL) == "https://sikemux.fernhill.example",
            "extractServerOrigin reads valid ?server="
        )
    }

    private static func checkAuthConfigDecoding() throws {
        let clerkJSON = """
            {
              "schemaVersion": 1,
              "serverName": "Sikemux Cloud",
              "provider": "clerk",
              "authMode": "clerk",
              "apiOrigin": "https://api.sikemux.com",
              "appOrigin": "https://app.sikemux.com",
              "clerk": {
                "issuer": "https://clerk.sikemux.com",
                "publishableKey": "pk_live_cloud",
                "macClientId": "mac_1",
                "authorizeUrl": "https://clerk.sikemux.com/oauth/authorize",
                "scopes": ["openid", "email"]
              },
              "network": {"relays": [{"url": "https://relay.sikemux.com", "location": "global"}]},
              "push": {"mode": "cloud", "relayAllowed": true},
              "features": ["orgs", "stash"]
            }
            """
        let clerkConfig = try JSONDecoder().decode(AuthConfig.self, from: Data(clerkJSON.utf8))
        expect(clerkConfig.effectiveAuthMode == .clerk, "decodes clerk authMode")
        expect(clerkConfig.serverName == "Sikemux Cloud", "decodes serverName")
        expect(clerkConfig.effectivePush.mode == .cloud && clerkConfig.effectivePush.enabled, "decodes cloud push")
        expect(clerkConfig.features == ["orgs", "stash"], "decodes features array")

        let oidcJSON = """
            {
              "schemaVersion": 1,
              "serverName": "Fernhill",
              "provider": "oidc",
              "authMode": "oidc",
              "apiOrigin": "https://sikemux.fernhill.example",
              "appOrigin": "https://sikemux.fernhill.example",
              "allowedDomains": ["fernhill.example"],
              "oidc": {
                "providerKind": "microsoft",
                "label": "Microsoft Entra ID",
                "icon": "microsoft",
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "clientId": "entra-client",
                "authorizationEndpoint": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "tokenEndpoint": "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
                "scopes": ["openid", "profile", "email"],
                "authorizeUrl": "/v1/auth/oidc/start",
                "exchangeUrl": "/v1/auth/oidc/exchange",
                "mobileExchangeUrl": "/v1/auth/oidc/mobile/exchange",
                "refreshUrl": "/v1/auth/oidc/refresh",
                "logoutUrl": "/v1/auth/oidc/logout",
                "pkceRequired": true
              },
              "network": {"relays": [{"url": "https://relay.fernhill.example", "location": "blr"}]},
              "push": {"mode": "none", "relayAllowed": false},
              "features": ["oidc", "zero_egress"]
            }
            """
        let oidcConfig = try JSONDecoder().decode(AuthConfig.self, from: Data(oidcJSON.utf8))
        expect(oidcConfig.effectiveAuthMode == .oidc, "decodes oidc authMode")
        expect(oidcConfig.oidc?.providerKind == .microsoft, "decodes microsoft providerKind")
        expect(oidcConfig.effectivePush.mode == .none && !oidcConfig.effectivePush.enabled, "decodes push none")
        expect(
            oidcConfig.oidc?.resolvedMobileExchangeUrl(apiOrigin: "https://sikemux.fernhill.example")
                == "https://sikemux.fernhill.example/v1/auth/oidc/mobile/exchange",
            "resolves relative mobileExchangeUrl"
        )
        expect(
            AuthConfigDiscovery.extractEmailDomain("alex@Fernhill.example") == "fernhill.example",
            "extracts email domain"
        )
    }

    private static func checkOidcPkceAndSessionDecoder() throws {
        // RFC 7636 Appendix B S256 vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        let expectedChallenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        expect(OidcPkce.codeChallenge(for: verifier) == expectedChallenge, "RFC 7636 S256 test vector matches")

        let generated = OidcPkce.generate()
        expect(generated.verifier.count >= 43, "verifier length >= 43")
        expect(OidcPkce.codeChallenge(for: generated.verifier) == generated.challenge, "generated challenge matches")

        let oidc = OidcAuthConfig(
            providerKind: .microsoft,
            label: "Microsoft Entra ID",
            authorizeUrl: "/v1/auth/oidc/start",
            mobileExchangeUrl: "/v1/auth/oidc/mobile/exchange"
        )
        let authorizeURL = OidcPkce.buildAuthorizeURL(
            oidc: oidc,
            apiOrigin: URL(string: "https://sikemux.fernhill.example")!,
            redirectUri: OidcPkce.redirectUri(scheme: "sikemux"),
            challenge: OidcPkce.Challenge(verifier: "v1", challenge: "ch1", state: "st-9"),
            prompt: "login"
        )
        expect(authorizeURL != nil, "builds authorize URL")
        let items = URLComponents(url: authorizeURL!, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let query = Dictionary(uniqueKeysWithValues: items.compactMap { item in item.value.map { (item.name, $0) } })
        expect(query["flow"] == "mobile", "authorize URL includes flow=mobile")
        expect(query["redirect_uri"] == "sikemux://auth/oidc/callback", "authorize URL includes redirect_uri")
        expect(query["state"] == "st-9", "authorize URL includes state")
        expect(query["code_challenge"] == "ch1", "authorize URL includes code_challenge")
        expect(query["code_challenge_method"] == "S256", "authorize URL includes S256")
        expect(query["prompt"] == "login", "authorize URL includes prompt")

        let goodCallback = URL(string: "sikemux://auth/oidc/callback?code=abc123&state=st-9")!
        expect(
            OidcPkce.parseCallback(goodCallback, scheme: "sikemux", expectedState: "st-9") == .code("abc123"),
            "parses matching callback"
        )
        let badState = URL(string: "sikemux://auth/oidc/callback?code=abc123&state=wrong")!
        expect(
            OidcPkce.parseCallback(badState, scheme: "sikemux", expectedState: "st-9")
                == .failure(code: "state_mismatch", description: "The sign-in state did not match."),
            "rejects mismatched state"
        )

        let exchangeJSON = """
            {
              "accessToken": "jwt-access-1",
              "expiresAt": 1765000600,
              "refreshToken": "ref-1",
              "refreshExpiresAt": 1766210200,
              "sessionId": "sess_abc",
              "sessionCreatedAt": "2026-12-24T00:00:00Z",
              "user": {
                "id": "usr_1",
                "name": "Alex",
                "email": "alex@fernhill.example",
                "avatarUrl": "https://sikemux.fernhill.example/avatar.png"
              }
            }
            """
        let session = try OidcSessionDecoder.decode(
            data: Data(exchangeJSON.utf8),
            providerLabel: "Microsoft Entra ID",
            fallbackUser: nil,
            nowEpochSeconds: 1_765_000_000
        )
        expect(session.accessToken == "jwt-access-1", "decodes accessToken")
        expect(session.refreshToken == "ref-1", "decodes refreshToken")
        expect(session.expiresAtEpochSeconds == 1_765_000_600, "decodes Unix-second expiresAt")
        expect(session.isFresh(nowEpochSeconds: 1_765_000_500), "fresh outside 30s margin")
        expect(!session.isFresh(nowEpochSeconds: 1_765_000_580), "stale inside 30s margin")
        expect(
            session.user.id == "usr_1"
                && session.user.displayName == "Alex"
                && session.user.imageUrl == "https://sikemux.fernhill.example/avatar.png",
            "decodes user including avatarUrl"
        )
    }
}
