// Runs in the isolated `sikemux` helper WKContentWorld across EVERY frame (including
// cross-origin sign-in iframes). Never touches the page's own JS world or console.
// Reports login typing, submissions, and field-state transitions strictly to the
// private `sikemuxLogin` native message handler.
(() => {
    if (window.__sikemuxLoginInstalled) return;
    window.__sikemuxLoginInstalled = true;

    const handler =
        window.webkit &&
        window.webkit.messageHandlers &&
        window.webkit.messageHandlers.sikemuxLogin;
    if (!handler || typeof handler.postMessage !== "function") return;
    const postRaw = handler.postMessage.bind(handler);
    const post = (payload) => {
        try {
            postRaw(JSON.stringify(payload));
        } catch {}
    };

    const seenPasswords = new WeakSet();
    const trustedPasswords = new WeakSet();
    const markBlind = (el) => {
        if (!el || typeof el !== "object") return;
        seenPasswords.add(el);
        if (typeof window.__sikemuxMarkBlind === "function") {
            window.__sikemuxMarkBlind(el);
        }
        try {
            if (
                window.top &&
                window.top !== window &&
                typeof window.top.__sikemuxMarkBlind === "function"
            ) {
                window.top.__sikemuxMarkBlind(el);
            }
        } catch {}
    };

    const attrLower = (el, name) =>
        ((el && el.getAttribute && el.getAttribute(name)) || "").trim().toLowerCase();

    const fieldHints = (el) => {
        const parts = [
            attrLower(el, "name"),
            attrLower(el, "id"),
            attrLower(el, "placeholder"),
            attrLower(el, "aria-label"),
            attrLower(el, "autocomplete"),
        ];
        if (el.labels && el.labels[0]) {
            parts.push((el.labels[0].innerText || "").trim().toLowerCase());
        }
        return parts.filter(Boolean).join(" ");
    };

    const OTP_RE =
        /\b(?:otp|totp|2fa|mfa|one[-_ ]?time|verification[-_ ]?code|security[-_ ]?code|auth(?:enticator)?[-_ ]?code|sms[-_ ]?code|passcode|pin[-_ ]?code)\b/i;
    const USER_RE =
        /\b(?:user(?:name|id)?|e?-?mail|login|account|handle|identifier|phone|mobile|member)\b/i;
    const SKIP_USER_RE =
        /\b(?:search|query|captcha|csrf|token|coupon|promo|zip|postal|card|cvv|cvc|otp|totp|2fa|mfa|code)\b/i;
    const IGNORE_BUTTON_RE =
        /\b(?:show|hide|reveal|toggle|eye|forgot|reset|cancel|back|close|dismiss|help|privacy|terms)\b/i;
    const STEP_BUTTON_RE =
        /\b(?:next|continue|sign\s*in|log\s*in|submit|proceed|verify)\b/i;

    const isVisible = (el) => {
        if (!el || !el.isConnected) return false;
        if (el.disabled || el.hidden) return false;
        if (el.closest && el.closest('[aria-hidden="true"], [hidden], [inert]')) return false;
        let style;
        try {
            style = getComputedStyle(el);
        } catch {
            return false;
        }
        if (!style || style.display === "none" || style.visibility === "hidden" || parseFloat(style.opacity) === 0) {
            return false;
        }
        const rect = el.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0;
    };

    const isOtpInput = (el) => {
        if (!el || el.tagName !== "INPUT") return false;
        const ac = attrLower(el, "autocomplete");
        if (ac === "one-time-code") return true;
        const type = (el.type || "").toLowerCase();
        if (!["text", "tel", "number", "password"].includes(type)) return false;
        const hints = fieldHints(el);
        if (OTP_RE.test(hints)) return true;
        return false;
    };

    const isPasswordInput = (el) => {
        if (!el || el.tagName !== "INPUT") return false;
        if (isOtpInput(el)) return false;
        if (seenPasswords.has(el)) return true;
        if (el.type === "password" || attrLower(el, "type") === "password") {
            markBlind(el);
            return true;
        }
        const ac = attrLower(el, "autocomplete");
        if (/\b(?:current|new)-password\b/.test(ac)) {
            markBlind(el);
            return true;
        }
        return false;
    };

    const walkInputs = (root, out) => {
        if (!root || typeof root.querySelectorAll !== "function") return out;
        for (const el of root.querySelectorAll("input")) {
            out.push(el);
        }
        const doc = root.ownerDocument || document;
        const start = root === doc ? doc.documentElement : root;
        if (!start) return out;
        const walker = doc.createTreeWalker(start, NodeFilter.SHOW_ELEMENT);
        if (start.shadowRoot) walkInputs(start.shadowRoot, out);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            if (node.shadowRoot) walkInputs(node.shadowRoot, out);
        }
        return out;
    };

    const allInputs = (scope) => walkInputs(scope || document, []);

    const scoreUsernameCandidate = (el, passwordEl) => {
        if (!el || el.tagName !== "INPUT" || !isVisible(el)) return -1;
        if (isPasswordInput(el) || isOtpInput(el)) return -1;
        const type = (el.type || "text").toLowerCase();
        if (!["email", "text", "tel"].includes(type)) return -1;
        const val = (el.value || "").trim();
        if (!val || val.length > 320) return -1;
        const hints = fieldHints(el);
        if (SKIP_USER_RE.test(hints)) return -1;
        let score = 1;
        const ac = attrLower(el, "autocomplete");
        if (ac === "username" || ac === "email") score += 6;
        if (type === "email") score += 5;
        if (USER_RE.test(hints)) score += 4;
        if (val.includes("@")) score += 3;
        if (passwordEl) {
            const pos = el.compareDocumentPosition(passwordEl);
            if (pos & Node.DOCUMENT_POSITION_FOLLOWING) score += 2;
        }
        return score;
    };

    const findUsername = (passwordEl, scope) => {
        const scopes = [];
        if (scope) scopes.push(scope);
        if (passwordEl && passwordEl.form && passwordEl.form !== scope) scopes.push(passwordEl.form);
        scopes.push(document);
        for (const root of scopes) {
            let best = null;
            let bestScore = -1;
            for (const input of allInputs(root)) {
                const score = scoreUsernameCandidate(input, passwordEl);
                if (score > bestScore) {
                    bestScore = score;
                    best = input;
                }
            }
            if (best) return (best.value || "").trim().slice(0, 320);
        }
        return "";
    };

    const findActivePassword = (scope) => {
        const roots = scope ? [scope, document] : [document];
        for (const root of roots) {
            const matches = allInputs(root).filter(
                (el) => isPasswordInput(el) && isVisible(el) && el.value && el.value.length > 0,
            );
            if (matches.length > 0) return matches[matches.length - 1];
        }
        return null;
    };

    let lastFieldStateKey = null;
    const reportFieldState = (force) => {
        const inputs = allInputs(document);
        let hasPasswordField = false;
        let hasOtpField = false;
        for (const el of inputs) {
            if (isPasswordInput(el)) {
                markBlind(el);
                if (isVisible(el)) hasPasswordField = true;
            } else if (isOtpInput(el) && isVisible(el)) {
                hasOtpField = true;
            }
        }
        const key = `${hasPasswordField ? 1 : 0}:${hasOtpField ? 1 : 0}`;
        if (!force && key === lastFieldStateKey) return;
        lastFieldStateKey = key;
        post({
            kind: "fieldState",
            hasPasswordField,
            hasOtpField,
            title: (document.title || "").trim().slice(0, 200),
        });
    };

    let stateTimer = null;
    const scheduleFieldState = () => {
        if (stateTimer != null) clearTimeout(stateTimer);
        stateTimer = setTimeout(() => {
            stateTimer = null;
            reportFieldState(false);
        }, 250);
    };

    const targetOf = (event) => (event.composedPath ? event.composedPath()[0] : event.target);

    const handlePasswordTyping = (el) => {
        if (!isPasswordInput(el)) return;
        markBlind(el);
        const value = el.value || "";
        post({
            kind: "typing",
            hasValue: value.length > 0,
            password: value,
            username: findUsername(el, el.form),
            title: (document.title || "").trim().slice(0, 200),
        });
    };

    document.addEventListener(
        "focusin",
        (event) => {
            if (!event.isTrusted) return;
            const el = targetOf(event);
            if (isPasswordInput(el)) handlePasswordTyping(el);
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "input",
        (event) => {
            if (!event.isTrusted) return;
            const el = targetOf(event);
            if (isPasswordInput(el)) {
                trustedPasswords.add(el);
                handlePasswordTyping(el);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "change",
        (event) => {
            if (!event.isTrusted) return;
            const el = targetOf(event);
            if (isPasswordInput(el)) {
                trustedPasswords.add(el);
                handlePasswordTyping(el);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "paste",
        (event) => {
            if (!event.isTrusted) return;
            const el = targetOf(event);
            if (isPasswordInput(el)) {
                trustedPasswords.add(el);
                const run = () => handlePasswordTyping(el);
                if (typeof queueMicrotask === "function") queueMicrotask(run);
                else setTimeout(run, 0);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "focusout",
        (event) => {
            if (!event.isTrusted) return;
            const el = targetOf(event);
            if (isPasswordInput(el)) {
                post({
                    kind: "blur",
                    hasValue: Boolean(el.value && el.value.length > 0),
                });
            }
        },
        { capture: true, passive: true },
    );

    const postSubmit = (mode, passwordEl, scope) => {
        const password = passwordEl.value || "";
        if (!password) return;
        markBlind(passwordEl);
        post({
            kind: "submit",
            mode,
            username: findUsername(passwordEl, scope || passwordEl.form),
            password,
            title: (document.title || "").trim().slice(0, 200),
        });
    };

    const postUsernameStep = (scope) => {
        const username = findUsername(null, scope);
        if (!username) return;
        post({
            kind: "usernameStep",
            username,
            title: (document.title || "").trim().slice(0, 200),
        });
    };

    document.addEventListener(
        "submit",
        (event) => {
            const form = event.target && event.target.tagName === "FORM" ? event.target : null;
            const pw = findActivePassword(form);
            if (pw) {
                if (event.isTrusted || trustedPasswords.has(pw)) {
                    postSubmit("form", pw, form);
                }
            } else if (event.isTrusted) {
                postUsernameStep(form);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "keydown",
        (event) => {
            if (!event.isTrusted || event.key !== "Enter") return;
            const el = targetOf(event);
            if (!el) return;
            const scope = el.form || null;
            if (isPasswordInput(el) && el.value) {
                trustedPasswords.add(el);
                postSubmit("enter", el, scope);
                return;
            }
            const pw = findActivePassword(scope);
            if (pw) {
                postSubmit("enter", pw, scope);
            } else if (scoreUsernameCandidate(el, null) > 0) {
                postUsernameStep(scope);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener(
        "click",
        (event) => {
            if (!event.isTrusted) return;
            const raw = targetOf(event);
            const btn =
                raw && raw.closest
                    ? raw.closest('button, input[type="submit"], input[type="button"], [role="button"], a')
                    : null;
            if (!btn) return;
            const label = [
                btn.innerText || btn.textContent || "",
                attrLower(btn, "aria-label"),
                attrLower(btn, "title"),
                btn.tagName === "INPUT" ? btn.value || "" : "",
            ]
                .join(" ")
                .trim();
            if (IGNORE_BUTTON_RE.test(label)) return;
            const scope = btn.form || (btn.closest && btn.closest("form")) || null;
            const pw = findActivePassword(scope);
            if (pw) {
                postSubmit("click", pw, scope);
                return;
            }
            if (btn.type === "submit" || STEP_BUTTON_RE.test(label)) {
                postUsernameStep(scope);
            }
        },
        { capture: true, passive: true },
    );

    document.addEventListener("DOMContentLoaded", () => reportFieldState(true), { once: true });
    window.addEventListener("load", () => reportFieldState(true), { once: true });

    try {
        const observer = new MutationObserver(() => scheduleFieldState());
        observer.observe(document, {
            subtree: true,
            childList: true,
            attributes: true,
            attributeFilter: ["type", "style", "class", "hidden", "aria-hidden"],
        });
    } catch {}
})();
