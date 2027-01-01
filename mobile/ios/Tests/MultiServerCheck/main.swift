import Foundation

@main
struct MultiServerCheck {
    static func main() throws {
        try checkServerIdAndInvites()
        try checkOrgJoinLinks()
        try checkHttpsDeepLinksAndRoute()
        try checkServerOriginMatchingFailClosed()
        try checkHostSignInCopyElsewhereFallback()
        try checkAuthConfigDecoding()
        try checkOidcPkceAndSessionDecoder()
        try checkTokenErrorClassification()
        print("ok")
    }

    private static func expect(_ condition: @autoclosure () throws -> Bool, _ message: String) rethrows {
        if !(try condition()) {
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
        expect(ServerId.canonicalOrigin("https://@sikemux.fernhill.example") == nil, "rejects empty userinfo")
        expect(ServerId.canonicalOrigin("https://sikemux.fernhill.example/path") == nil, "rejects paths")
        expect(ServerId.canonicalOrigin("https://sikemux.fernhill.example///") == nil, "rejects repeated slashes")
        expect(ServerId.canonicalOrigin("https://sikemux.fernhill.example?") == nil, "rejects empty query")
        expect(ServerId.canonicalOrigin("https://sikemux.fernhill.example#") == nil, "rejects empty fragment")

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

    private static func checkOrgJoinLinks() throws {
        let token = String(repeating: "A", count: 43)
        let swishxId = ServerId.fromOrigin("https://api.sikemux.swishx.com")!

        let cloudBare = OrgJoinInvite(token: token, serverOrigin: nil, serverId: .cloud)
        expect(
            OrgJoinLink.parse("sikemux://join#\(token)") == .valid(cloudBare),
            "cloud join link parses without server origin"
        )
        expect(
            cloudBare.rpcServerOrigin() == ServerId.cloudOrigin,
            "cloud join sends explicit cloud origin so self-hosted primary never receives it"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.com%2F#\(token)")
                == .valid(cloudBare),
            "explicit cloud server normalizes to cloud invite"
        )
        let swishxInvite = OrgJoinInvite(
            token: token,
            serverOrigin: "https://api.sikemux.swishx.com",
            serverId: swishxId
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com%2F#\(token)")
                == .valid(swishxInvite),
            "self-hosted join link preserves canonical origin and derived ServerId"
        )
        expect(
            swishxInvite.rpcServerOrigin() == "https://api.sikemux.swishx.com",
            "self-hosted join sends canonical self-hosted origin"
        )
        expect(
            OrgJoinLink.parse("sikemux-dev://join?server=http%3A%2F%2Flocalhost%3A8787&token=\(token)")
                == .valid(
                    OrgJoinInvite(
                        token: token,
                        serverOrigin: "http://localhost:8787",
                        serverId: ServerId.fromOrigin("http://localhost:8787")!
                    )
                ),
            "dev loopback join link parses query token"
        )

        expect(
            OrgJoinLink.parse("sikemux://join?server=http%3A%2F%2Fapi.sikemux.swishx.com#\(token)") == .invalidServer,
            "rejects non-loopback http server origin"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=javascript%3Aalert(1)#\(token)") == .invalidServer,
            "rejects javascript scheme in server origin"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=https%3A%2F%2Fu%3Ap%40api.sikemux.swishx.com#\(token)")
                == .invalidServer,
            "rejects userinfo in server origin"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com%2Fevil#\(token)")
                == .invalidServer,
            "rejects path injection in server origin"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=#\(token)") == .invalidServer,
            "rejects empty server param rather than falling back to cloud"
        )
        expect(
            OrgJoinLink.parse(
                "sikemux://join?server=https%3A%2F%2Fa.example&server=https%3A%2F%2Fb.example#\(token)"
            ) == .invalidServer,
            "rejects conflicting server params"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?server=https%3A%2F%2Fapi.sikemux.swishx.com#short") == .invalidToken,
            "rejects malformed join token"
        )
        expect(
            OrgJoinLink.parse("sikemux://join#%20\(token)") == .invalidToken,
            "rejects leading whitespace in fragment token"
        )
        expect(
            OrgJoinLink.parse("sikemux://join?token=\(token)%20") == .invalidToken,
            "rejects trailing whitespace in query token"
        )
        expect(OrgJoinLink.parse("sikemux://servers") == nil, "ignores non-join links")
    }

    private static func checkHttpsDeepLinksAndRoute() throws {
        let token = String(repeating: "B", count: 43)
        let acmeOrigin = "https://sikemux.acme.example"
        let acmePortOrigin = "https://sikemux.acme.example:8443"
        let acmeId = ServerId.fromOrigin(acmeOrigin)!
        let acmePortId = ServerId.fromOrigin(acmePortOrigin)!

        // Cloud HTTPS preserves explicit Cloud origin instead of collapsing to nil.
        expect(
            Route(url: URL(string: "https://app.sikemux.com/host-sign-in?code=bcdf-ghjk")!)
                == .hostSignIn(code: "BCDF-GHJK", serverOrigin: "https://app.sikemux.com"),
            "cloud HTTPS host-sign-in preserves explicit cloud origin"
        )
        expect(
            Route(url: URL(string: "https://app.sikemux.com/Host-Sign-In?code=bcdf-ghjk")!)
                == .hostSignIn(code: "BCDF-GHJK", serverOrigin: "https://app.sikemux.com"),
            "HTTPS route matching is case-insensitive"
        )
        expect(
            Route(url: URL(string: "https://app.sikemux.com/s/shr_cloud1#fragKey")!)
                == .share(id: "shr_cloud1", key: "fragKey", serverOrigin: "https://app.sikemux.com"),
            "cloud HTTPS /s/ preserves explicit cloud origin and fragment key"
        )
        expect(
            Route(url: URL(string: "https://app.sikemux.com/share/shr_cloud2#fragKey2")!)
                == .share(id: "shr_cloud2", key: "fragKey2", serverOrigin: "https://app.sikemux.com"),
            "cloud HTTPS /share/ preserves explicit cloud origin"
        )

        // EE HTTPS preserves EE origin, custom ports, and explicit ?server= overrides (including Cloud).
        expect(
            Route(url: URL(string: "\(acmeOrigin)/host-sign-in?code=wxyz-1234")!)
                == .hostSignIn(code: "WXYZ-1234", serverOrigin: acmeOrigin),
            "EE HTTPS host-sign-in extracts EE origin"
        )
        expect(
            Route(
                url: URL(
                    string: "\(acmeOrigin)/host-sign-in?code=wxyz-1234&server=https%3A%2F%2Fapi.sikemux.com"
                )!
            ) == .hostSignIn(code: "WXYZ-1234", serverOrigin: "https://api.sikemux.com"),
            "explicit ?server= cloud origin overrides EE page origin (no double-optional fallback)"
        )
        expect(
            Route(url: URL(string: "\(acmePortOrigin)/s/shr_ee1#secretFrag")!)
                == .share(id: "shr_ee1", key: "secretFrag", serverOrigin: acmePortOrigin),
            "EE HTTPS share preserves custom port origin"
        )
        expect(
            Route(url: URL(string: "\(acmeOrigin)/s/shr_ee2?key=queryLeak")!)
                == .share(id: "shr_ee2", key: nil, serverOrigin: acmeOrigin),
            "HTTPS share ignores query key and reads fragment strictly"
        )

        // Custom scheme allowlist and optional ?server=.
        expect(
            Route(url: URL(string: "sikemux://host-sign-in?code=bcdf-ghjk")!)
                == .hostSignIn(code: "BCDF-GHJK", serverOrigin: nil),
            "custom scheme without ?server= keeps nil serverOrigin"
        )
        expect(
            Route(
                url: URL(
                    string: "sikemux://host-sign-in?code=bcdf-ghjk&server=https%3A%2F%2Fapp.sikemux.com"
                )!
            ) == .hostSignIn(code: "BCDF-GHJK", serverOrigin: "https://app.sikemux.com"),
            "custom scheme with explicit cloud ?server= preserves cloud origin"
        )
        expect(
            Route(
                url: URL(
                    string: "sikemux-dev://share/shr_9?server=https%3A%2F%2Fapi.acme.example#k123"
                )!
            ) == .share(id: "shr_9", key: "k123", serverOrigin: "https://api.acme.example"),
            "sikemux-dev custom scheme share parses with explicit EE server"
        )
        expect(
            Route(url: URL(string: "ftp://host-sign-in?code=BCDF-GHJK")!) == nil,
            "rejects ftp scheme"
        )
        expect(
            Route(url: URL(string: "evil://share/shr_1#key")!) == nil,
            "rejects unknown custom scheme"
        )
        expect(
            Route(url: URL(string: "file:///host-sign-in")!) == nil,
            "rejects file scheme"
        )
        expect(
            Route(url: URL(string: "http://sikemux.acme.example/host-sign-in?code=BCDF-GHJK")!) == nil,
            "rejects http scheme"
        )

        // HTTPS /server and /join on EE and Cloud origins.
        expect(
            ServerInviteLink.parse("\(acmeOrigin)/server?name=Acme%20Eng")
                == ServerInvite(origin: acmeOrigin, serverId: acmeId, suggestedName: "Acme Eng"),
            "EE HTTPS /server parses invite"
        )
        expect(
            ServerInviteLink.parse(
                "https://app.sikemux.com/server?url=https%3A%2F%2Fsikemux.acme.example&name=Acme"
            ) == ServerInvite(origin: acmeOrigin, serverId: acmeId, suggestedName: "Acme"),
            "Cloud HTTPS /server?url= parses invite"
        )
        expect(
            ServerInviteLink.parse("https://app.sikemux.com/server") == nil,
            "Cloud HTTPS /server without ?url= is rejected"
        )
        expect(
            OrgJoinLink.parse("\(acmePortOrigin)/Join#\(token)")
                == .valid(OrgJoinInvite(token: token, serverOrigin: acmePortOrigin, serverId: acmePortId)),
            "EE HTTPS /Join parses case-insensitively with port"
        )
        expect(
            OrgJoinLink.parse("https://app.sikemux.com/join#\(token)")
                == .valid(OrgJoinInvite(token: token, serverOrigin: nil, serverId: .cloud)),
            "Cloud HTTPS /join resolves to .cloud"
        )
        expect(
            OrgJoinLink.parse("\(acmeOrigin)/join?server=http%3A%2F%2Fevil.example#\(token)") == .invalidServer,
            "EE HTTPS /join rejects insecure ?server="
        )

        // Security hardening: post-decode dot segments, port :0, control chars, code/shareId format.
        expect(
            ServerId.canonicalOrigin("https://sikemux.acme.example:0") == nil,
            "canonicalOrigin rejects port :0"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example:0/host-sign-in?code=BCDF-GHJK")!) == nil,
            "Route rejects port :0"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example/s/%2e%2e#key")!) == nil,
            "Route rejects percent-encoded dot-dot segment"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example/s/%2e#key")!) == nil,
            "Route rejects percent-encoded dot segment"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example/host-sign-in?code=bad%0Acode")!) == nil,
            "Route rejects control chars in query"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example/s/shr_1#bad%0Akey")!) == nil,
            "Route rejects control chars in fragment"
        )
        expect(
            Route(url: URL(string: "sikemux://host-sign-in?code=NOT-A-VALID-CODE")!) == nil,
            "Route rejects malformed host sign-in code"
        )
        expect(
            Route(url: URL(string: "https://sikemux.acme.example/s/bad%20id#key")!) == nil,
            "Route rejects malformed shareId"
        )
    }

    private static func checkServerOriginMatchingFailClosed() throws {
        let fernhillId = ServerId.fromOrigin("https://api.fernhill.example")!
        let planes = [
            ServerPlaneDescriptor(serverId: .cloud, appOrigin: "https://app.sikemux.com"),
            ServerPlaneDescriptor(serverId: fernhillId, appOrigin: "https://app.fernhill.example"),
        ]
        expect(
            ServerOriginMatcher.matchExplicitOrigin("https://api.fernhill.example", planes: planes) == fernhillId,
            "matches EE plane by apiOrigin"
        )
        expect(
            ServerOriginMatcher.matchExplicitOrigin("https://app.fernhill.example", planes: planes) == fernhillId,
            "matches EE plane by appOrigin"
        )
        expect(
            ServerOriginMatcher.matchExplicitOrigin("https://app.sikemux.com", planes: planes) == .cloud,
            "matches Cloud plane by web origin"
        )
        expect(
            ServerOriginMatcher.matchExplicitOrigin("https://api.sikemux.com", planes: planes) == .cloud,
            "matches Cloud plane by api origin"
        )
        expect(
            ServerOriginMatcher.matchExplicitOrigin("https://unknown.example", planes: planes) == nil,
            "fails closed with nil for unregistered explicit origin"
        )
        expect(
            ServerOriginMatcher.matchExplicitOrigin("http://evil.example", planes: planes) == nil,
            "fails closed with nil for malformed explicit origin"
        )
    }

    private static func checkHostSignInCopyElsewhereFallback() throws {
        expect(
            HostSignInCopy.elsewhere(
                isCloud: true,
                origin: "https://api.sikemux.com",
                appOrigin: "https://app.sikemux.com"
            ) == "Add it at app.sikemux.com/host.",
            "Cloud uses app.sikemux.com/host"
        )
        expect(
            HostSignInCopy.elsewhere(
                isCloud: true,
                origin: "https://api.sikemux.com",
                appOrigin: ""
            ) == "Add it at app.sikemux.com/host.",
            "empty appOrigin falls back to app.sikemux.com/host"
        )
        expect(
            HostSignInCopy.elsewhere(
                isCloud: false,
                origin: "https://api.fernhill.example",
                appOrigin: "https://app.fernhill.example"
            ) == "Add it at app.fernhill.example/host.",
            "EE uses valid appOrigin"
        )
        expect(
            HostSignInCopy.elsewhere(
                isCloud: false,
                origin: "https://sikemux.acme.example:8443",
                appOrigin: "http://invalid-origin"
            ) == "Add it at sikemux.acme.example:8443/host.",
            "invalid appOrigin falls back to EE origin with port"
        )
        expect(
            HostSignInCopy.elsewhere(
                isCloud: false,
                origin: "https://sikemux.acme.example:8443",
                appOrigin: nil
            ) == "Add it at sikemux.acme.example:8443/host.",
            "nil appOrigin falls back to EE origin with port"
        )
        expect(
            HostSignInCopy.unregisteredServerProblem(for: "https://unknown.example:8443")
                .contains("unknown.example:8443"),
            "unregisteredServerProblem includes host and port"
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

    private struct FakeClerkProblem: TokenStatusError {
        let status: Int?
        let message: String
        var tokenErrorStatus: Int? { status }
        var tokenErrorMessage: String { message }
        var isTerminalTokenFailure: Bool { status == 401 || status == 404 }
    }

    private static func checkTokenErrorClassification() throws {
        let offlineMsg = "Can't reach Sikemux. Check the phone is online."

        let flatInvalidGrant = OidcSessionDecoder.parseError(
            status: 400,
            data: Data(#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#.utf8)
        )
        expect(flatInvalidGrant.code == "invalid_grant", "parses flat RFC 6749 error code")
        expect(flatInvalidGrant.message == "Refresh token revoked", "parses flat RFC 6749 error_description")

        let nestedInvalidGrant = OidcSessionDecoder.parseError(
            status: 400,
            data: Data(#"{"error":{"code":"invalid_grant","message":"Token expired"}}"#.utf8)
        )
        expect(nestedInvalidGrant.code == "invalid_grant", "parses nested ApiError code")
        expect(nestedInvalidGrant.message == "Token expired", "parses nested ApiError message")

        let offlineOidc = OidcAuthError.exchangeFailed(status: nil, code: nil, message: offlineMsg)
        expect(!offlineOidc.isTerminalAuthFailure, "offline refresh error is not terminal")
        try expect(
            try TokenErrorMapper.classify(offlineOidc, offlineMessage: offlineMsg)
                == .preserve(status: nil, message: offlineMsg),
            "offline OIDC error preserves nil status instead of becoming 401"
        )

        let server503 = OidcAuthError.exchangeFailed(status: 503, code: nil, message: "Temporarily unavailable")
        expect(!server503.isTerminalAuthFailure, "503 refresh error is not terminal")
        try expect(
            try TokenErrorMapper.classify(server503, offlineMessage: offlineMsg)
                == .preserve(status: 503, message: "Temporarily unavailable"),
            "503 OIDC error preserves 503 status"
        )

        let forbidden403 = OidcAuthError.exchangeFailed(status: 403, code: nil, message: "License expired")
        expect(!forbidden403.isTerminalAuthFailure, "403 refresh error is not terminal")
        try expect(
            try TokenErrorMapper.classify(forbidden403, offlineMessage: offlineMsg)
                == .preserve(status: 403, message: "License expired"),
            "403 OIDC error preserves 403 status"
        )

        let revoked400 = OidcAuthError.exchangeFailed(
            status: 400, code: "invalid_grant", message: "Refresh token revoked")
        expect(revoked400.isTerminalAuthFailure, "400 invalid_grant is terminal")
        try expect(
            try TokenErrorMapper.classify(revoked400, offlineMessage: offlineMsg)
                == .unauthorized(message: "Sign in again."),
            "400 invalid_grant maps to unauthorized"
        )

        let revoked401 = OidcAuthError.exchangeFailed(status: 401, code: nil, message: "Unauthorized")
        expect(revoked401.isTerminalAuthFailure, "401 refresh error is terminal")
        try expect(
            try TokenErrorMapper.classify(revoked401, offlineMessage: offlineMsg)
                == .unauthorized(message: "Sign in again."),
            "401 OIDC error maps to unauthorized"
        )

        try expect(
            try TokenErrorMapper.classify(OidcAuthError.signedOut, offlineMessage: offlineMsg)
                == .unauthorized(message: "Sign in again."),
            "signedOut maps to unauthorized"
        )

        try expect(
            try TokenErrorMapper.classify(OidcAuthError.invalidEndpoint, offlineMessage: offlineMsg)
                == .preserve(status: nil, message: "This server returned an invalid OIDC address."),
            "invalidEndpoint preserves nil status"
        )

        try expect(
            try TokenErrorMapper.classify(URLError(.notConnectedToInternet), offlineMessage: offlineMsg)
                == .preserve(status: nil, message: offlineMsg),
            "URLError maps to offline preserve instead of 401"
        )

        try expect(
            try TokenErrorMapper.classify(
                FakeClerkProblem(status: nil, message: offlineMsg), offlineMessage: offlineMsg)
                == .preserve(status: nil, message: offlineMsg),
            "offline Clerk error preserves nil status"
        )
        try expect(
            try TokenErrorMapper.classify(
                FakeClerkProblem(status: 401, message: "expired"), offlineMessage: offlineMsg)
                == .unauthorized(message: "Sign in again."),
            "401 Clerk error maps to unauthorized"
        )
        try expect(
            try TokenErrorMapper.classify(
                FakeClerkProblem(status: 404, message: "missing"), offlineMessage: offlineMsg)
                == .unauthorized(message: "Sign in again."),
            "404 Clerk error maps to unauthorized"
        )

        var sawCancellation = false
        do {
            _ = try TokenErrorMapper.classify(CancellationError(), offlineMessage: offlineMsg)
        } catch is CancellationError {
            sawCancellation = true
        }
        expect(sawCancellation, "CancellationError is rethrown unchanged")
    }
}
