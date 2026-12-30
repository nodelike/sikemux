/** A shared chat's link: which share, and the key that reads it. The key never reaches a server. */
export interface ShareLink {
    readonly id: string;
    readonly key: string;
}

/** An external magic approval link (`/r/<token>#<key>`). The `#key` never leaves the browser. */
export interface RequestLink {
    readonly token: string;
    readonly key: string;
}

const ID = /^[A-Za-z0-9_-]{22}$/;
const REQUEST_TOKEN = /^[A-Za-z0-9_-]{32,128}$/;
const KEY = /^[A-Za-z0-9_-]{43}$/;
const TRAILING_PUNCTUATION = /(?:[.,;:!?)>\]]|%3[Ee]|%5[Dd]|%29|%2[Cc]|%3[Bb]|%3[Aa]|%21|%3[Ff])+$/;

function cleanFragmentKey(rawHash: string, trimTrailingPunctuation: boolean): string {
    let key = rawHash.startsWith("#") ? rawHash.slice(1) : rawHash;
    if (trimTrailingPunctuation) key = key.replace(TRAILING_PUNCTUATION, "");
    return key;
}

function readLink(text: string, idIn: (url: URL) => string | undefined, trimTrailingPunctuation = false): ShareLink | null {
    let url: URL;
    try {
        url = new URL(text.trim());
    } catch {
        return null;
    }
    const key = cleanFragmentKey(url.hash, trimTrailingPunctuation);
    const id = idIn(url);
    if (!id || !ID.test(id) || !KEY.test(key)) return null;
    return { id, key };
}

/**
 * Reads a share link from the web app, `https://app.sikemux.com/s/<id>#<key>`, or from an app,
 * `sikemux://share/<id>#<key>` and its dev build's scheme. Anything else is null.
 */
export function parseShareLink(text: string): ShareLink | null {
    return readLink(text, (url) => {
        const app = url.protocol === "sikemux:" || url.protocol === "sikemux-dev:";
        const path = app ? `${url.host}${url.pathname}` : url.pathname;
        return (app ? /^share\/([^/]+)\/?$/ : /^\/s\/([^/]+)\/?$/).exec(path)?.[1];
    });
}

/** Reads a shared page's link, `https://app.sikemux.com/p/<id>#<key>`. Anything else is null. */
export function parsePageLink(text: string): ShareLink | null {
    return readLink(text, (url) => /^\/p\/([^/]+)\/?$/.exec(url.pathname)?.[1], true);
}

/**
 * Reads an external approval link, `https://app.sikemux.com/r/<token>#<key>`.
 * Returns null when the path is not `/r/<token>` or when the 32-byte `#key` fragment is missing/malformed.
 */
export function parseRequestLink(text: string): RequestLink | null {
    let url: URL;
    try {
        url = new URL(text.trim());
    } catch {
        return null;
    }
    const token = /^\/r\/([^/]+)\/?$/.exec(url.pathname)?.[1];
    const key = cleanFragmentKey(url.hash, true);
    if (!token || !REQUEST_TOKEN.test(token) || !KEY.test(key)) return null;
    return { token, key };
}

/**
 * Extracts only the `/r/<token>` part even when `#key` is missing, so the UI can distinguish
 * a malformed address from a valid link whose `#key` fragment was stripped.
 */
export function parseRequestToken(text: string): string | null {
    let url: URL;
    try {
        url = new URL(text.trim());
    } catch {
        return null;
    }
    const token = /^\/r\/([^/]+)\/?$/.exec(url.pathname)?.[1];
    return token && REQUEST_TOKEN.test(token) ? token : null;
}

/**
 * Copies the client-side `#key` onto a newly forwarded `/r/<childToken>` URL without ever sending
 * the key to the server.
 */
export function attachRequestKey(url: string, key: string): string {
    if (!KEY.test(key)) {
        throw new Error("Request link key must be 43 base64url characters.");
    }
    const parsed = new URL(url);
    parsed.hash = `#${key}`;
    return parsed.toString();
}

/** The link an installed app opens a share from. */
export function appShareLink(link: ShareLink, scheme = "sikemux"): string {
    return `${scheme}://share/${link.id}#${link.key}`;
}
