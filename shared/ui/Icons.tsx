import type { ReactNode } from "react";
import type { AgentType } from "../agents/catalog";

const codexLogo = new URL("../assets/agent-logos/codex.svg", import.meta.url).href;
const ompLogo = new URL("../assets/agent-logos/omp.svg", import.meta.url).href;
const museLogo = new URL("../assets/agent-logos/muse.svg", import.meta.url).href;
const antigravityLogo = new URL("../assets/agent-logos/antigravity.svg", import.meta.url).href;
const empryoLogo = new URL("../assets/agent-logos/empryo.svg", import.meta.url).href;

interface IconProps {
    size?: number;
    className?: string;
}

function Svg({
    size = 16,
    className,
    children,
    fill = "none",
    viewBox = "0 0 24 24",
}: IconProps & {
    children: React.ReactNode;
    fill?: string;
    viewBox?: string;
}) {
    return (
        <svg
            width={size}
            height={size}
            viewBox={viewBox}
            fill={fill}
            stroke="currentColor"
            strokeWidth={2}
            strokeLinecap="round"
            strokeLinejoin="round"
            className={className}
            aria-hidden="true">
            {children}
        </svg>
    );
}

const makeSvgIcon = (children: React.ReactNode, opts?: { fill?: string; viewBox?: string }) =>
    function Icon({ size, className }: IconProps) {
        return (
            <Svg size={size} className={className} {...opts}>
                {children}
            </Svg>
        );
    };

export function Logo({ size = 16, className }: IconProps) {
    return (
        <svg width={size} height={size} viewBox="4.5 -53.5 420 420" fill="currentColor" className={className} aria-hidden="true">
            <polygon points="257,72 331,29 331,114" />
            <polygon points="98,199 172,241 98,284" />
            <path
                d="M108 54
           C100 72, 96 90, 98 104
           C100 119, 106 133, 121 144
           C129 151, 139 158, 151 164
           L286 223
           C297 228, 306 236, 313 245
           C317 250, 320 255, 321 259
           C327 246, 331 229, 331 209
           C330 201, 328 194, 324 189
           C319 181, 314 175, 308 169
           C300 162, 290 155, 278 149
           L143 90
           C137 87, 132 84, 128 80
           C122 76, 117 71, 108 54
           Z"
            />
        </svg>
    );
}

const PIN_HEAD =
    "M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z";

export function IconPin({ size, className, filled = false }: IconProps & { filled?: boolean }) {
    return (
        <Svg size={size} className={className}>
            <path d="M12 17v5" />
            <path d={PIN_HEAD} fill={filled ? "currentColor" : "none"} />
        </Svg>
    );
}

export const IconPinOff = makeSvgIcon(
    <>
        <path d="M12 17v5" />
        <path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89" />
        <path d="m2 2 20 20" />
        <path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h11" />
    </>,
);

export const IconBookmark = makeSvgIcon(<path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z" />);

export const IconMoreVertical = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="1" />
        <circle cx="12" cy="5" r="1" />
        <circle cx="12" cy="19" r="1" />
    </>,
);
export const IconMore = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="1" />
        <circle cx="19" cy="12" r="1" />
        <circle cx="5" cy="12" r="1" />
    </>,
);
export const IconMenu = makeSvgIcon(
    <>
        <path d="M4 6h16" />
        <path d="M4 12h16" />
        <path d="M4 18h16" />
    </>,
);
export const IconMerge = makeSvgIcon(
    <>
        <circle cx="18" cy="18" r="3" />
        <circle cx="6" cy="6" r="3" />
        <path d="M6 21V9a9 9 0 0 0 9 9" />
    </>,
);
export const IconGavel = makeSvgIcon(
    <>
        <path d="m14 13-8.381 8.38a1 1 0 0 1-3.001-3l8.384-8.381" />
        <path d="m16 16 6-6" />
        <path d="m21.5 10.5-8-8" />
        <path d="m8 8 6-6" />
        <path d="m8.5 7.5 8 8" />
    </>,
);
export const IconPlus = makeSvgIcon(
    <>
        <path d="M5 12h14" />
        <path d="M12 5v14" />
    </>,
);
export const IconRefresh = makeSvgIcon(
    <>
        <path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" />
        <path d="M21 3v5h-5" />
        <path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" />
        <path d="M8 16H3v5" />
    </>,
);
export const IconShield = makeSvgIcon(
    <path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" />,
);
export const IconShieldBolt = makeSvgIcon(
    <>
        <path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" />
        <path d="M13 7.5 9 13h3l-1 4.5 4-5.5h-3z" fill="currentColor" stroke="none" />
    </>,
);
export const IconSearch = makeSvgIcon(
    <>
        <path d="m21 21-4.34-4.34" />
        <circle cx="11" cy="11" r="8" />
    </>,
);
export const IconImage = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <circle cx="9" cy="9" r="2" />
        <path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" />
    </>,
);
export const IconShare = makeSvgIcon(
    <>
        <circle cx="18" cy="5" r="3" />
        <circle cx="6" cy="12" r="3" />
        <circle cx="18" cy="19" r="3" />
        <path d="m8.59 13.51 6.83 3.98" />
        <path d="m15.41 6.51-6.82 3.98" />
    </>,
);
export const IconSend = makeSvgIcon(
    <>
        <path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" />
        <path d="m21.854 2.147-10.94 10.939" />
    </>,
);
export const IconEye = makeSvgIcon(
    <>
        <path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" />
        <circle cx="12" cy="12" r="3" />
    </>,
);
export const IconEyeOff = makeSvgIcon(
    <>
        <path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49" />
        <path d="M14.084 14.158a3 3 0 0 1-4.242-4.242" />
        <path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143" />
        <path d="m2 2 20 20" />
    </>,
);
export const IconEditor = makeSvgIcon(
    <>
        <path d="m18 16 4-4-4-4" />
        <path d="m6 8-4 4 4 4" />
        <path d="m14.5 4-5 16" />
    </>,
);
export const IconRun = makeSvgIcon(
    <path d="M6.5 6.4a1.6 1.6 0 0 1 2.406-1.382l9.598 5.598a1.6 1.6 0 0 1 .002 2.766l-9.6 5.6A1.6 1.6 0 0 1 6.5 17.6z" stroke="none" />,
    { fill: "currentColor" },
);
export const IconStop = makeSvgIcon(<rect x="6" y="6" width="12" height="12" rx="2" stroke="none" />, { fill: "currentColor" });
export const IconPause = makeSvgIcon(
    <>
        <rect x="6" y="5" width="4" height="14" rx="1" stroke="none" />
        <rect x="14" y="5" width="4" height="14" rx="1" stroke="none" />
    </>,
    { fill: "currentColor" },
);
export const IconGit = makeSvgIcon(
    <>
        <path d="M15 6a9 9 0 0 0-9 9V3" />
        <circle cx="18" cy="6" r="3" />
        <circle cx="6" cy="18" r="3" />
    </>,
);
export const IconBoard = makeSvgIcon(
    <>
        <path d="M5 3v14" />
        <path d="M12 3v8" />
        <path d="M19 3v18" />
    </>,
);
export const IconUser = makeSvgIcon(
    <>
        <path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2" />
        <circle cx="12" cy="7" r="4" />
    </>,
);
export const IconClock = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M12 6v6l4 2" />
    </>,
);
export const IconHistory = makeSvgIcon(
    <>
        <path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
        <path d="M3 3v5h5" />
        <path d="M12 7v5l4 2" />
    </>,
);
export const IconTimer = makeSvgIcon(
    <>
        <path d="M10 2L14 2" />
        <path d="M12 14L15 11" />
        <circle cx="12" cy="14" r="8" />
    </>,
);
export const IconAgent = makeSvgIcon(
    <>
        <rect x="2" y="4.5" width="20" height="15" rx="6" />
        <rect x="7" y="9.5" width="3" height="5" rx="1.5" fill="currentColor" stroke="none" />
        <rect x="14" y="9.5" width="3" height="5" rx="1.5" fill="currentColor" stroke="none" />
    </>,
);
export const IconAgents = IconAgent;
export const IconWindow = makeSvgIcon(
    <>
        <rect x="2" y="4" width="20" height="16" rx="2" />
        <path d="M6 8h.01" />
        <path d="M10 8h.01" />
        <path d="M14 8h.01" />
    </>,
);
export const IconContrast = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M12 18a6 6 0 0 0 0-12v12z" />
    </>,
);
export const IconCommand = makeSvgIcon(
    <>
        <path d="M12 19h8" />
        <path d="m4 17 6-6-6-6" />
    </>,
);
export const IconFolder = makeSvgIcon(
    <path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />,
);
export const IconInbox = makeSvgIcon(
    <>
        <path d="M22 12L16 12L14 15L10 15L8 12L2 12" />
        <path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" />
    </>,
);
export const IconPlug = makeSvgIcon(
    <>
        <path d="M12 22v-5" />
        <path d="M15 8V2" />
        <path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z" />
        <path d="M9 8V2" />
    </>,
);
export const IconPhone = makeSvgIcon(
    <>
        <rect x="5" y="2" width="14" height="20" rx="2" />
        <path d="M12 18h.01" />
    </>,
);
export const IconPower = makeSvgIcon(
    <>
        <path d="M12 2v10" />
        <path d="M18.4 6.6a9 9 0 1 1-12.77.04" />
    </>,
);
export const IconCoffee = makeSvgIcon(
    <>
        <path d="M10 2v2" />
        <path d="M14 2v2" />
        <path d="M16 8a1 1 0 0 1 1 1v8a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1h14a4 4 0 1 1 0 8h-1" />
        <path d="M6 2v2" />
    </>,
);
/** Two arrows passing each other: one model handing a chat to another. */
export const IconSwap = makeSvgIcon(
    <>
        <path d="M8 3 4 7l4 4" />
        <path d="M4 7h16" />
        <path d="m16 21 4-4-4-4" />
        <path d="M20 17H4" />
    </>,
);
/** An arrow going in through a door: signing in. */
export const IconLogIn = makeSvgIcon(
    <>
        <path d="m10 17 5-5-5-5" />
        <path d="M15 12H3" />
        <path d="M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4" />
    </>,
);
/** A door with an arrow leaving it: signing out. */
export const IconLogOut = makeSvgIcon(
    <>
        <path d="m16 17 5-5-5-5" />
        <path d="M21 12H9" />
        <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" />
    </>,
);
export const IconRotate = makeSvgIcon(
    <>
        <path d="M12 5H6a2 2 0 0 0-2 2v3" />
        <path d="m9 8 3-3-3-3" />
        <path d="M4 14v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2" />
    </>,
);
export const IconResume = makeSvgIcon(
    <>
        <path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
        <path d="M3 3v5h5" />
    </>,
);
export const IconRestore = makeSvgIcon(
    <>
        <rect x="2" y="3" width="20" height="5" rx="1" />
        <path d="M4 8v11a2 2 0 0 0 2 2h2" />
        <path d="M20 8v11a2 2 0 0 1-2 2h-2" />
        <path d="m9 15 3-3 3 3" />
        <path d="M12 12v9" />
    </>,
);
export const IconWand = makeSvgIcon(
    <>
        <path d="m21.64 3.64-1.28-1.28a1.21 1.21 0 0 0-1.72 0L2.36 18.64a1.21 1.21 0 0 0 0 1.72l1.28 1.28a1.2 1.2 0 0 0 1.72 0L21.64 5.36a1.2 1.2 0 0 0 0-1.72" />
        <path d="m14 7 3 3" />
        <path d="M5 6v4" />
        <path d="M19 14v4" />
        <path d="M10 2v2" />
        <path d="M7 8H3" />
        <path d="M21 16h-4" />
        <path d="M11 3H9" />
    </>,
);
export const IconReplace = makeSvgIcon(
    <>
        <path d="M14 4a1 1 0 0 1 1-1" />
        <path d="M15 10a1 1 0 0 1-1-1" />
        <path d="M21 4a1 1 0 0 0-1-1" />
        <path d="M21 9a1 1 0 0 1-1 1" />
        <path d="m3 7 3 3 3-3" />
        <path d="M6 10V5a2 2 0 0 1 2-2h2" />
        <rect x="3" y="14" width="7" height="7" rx="1" />
    </>,
);
export const IconCamera = makeSvgIcon(
    <>
        <path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z" />
        <circle cx="12" cy="13" r="3" />
    </>,
);
export const IconVideo = makeSvgIcon(
    <>
        <path d="m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5" />
        <rect x="2" y="6" width="14" height="12" rx="2" />
    </>,
);
export const IconLaptop = makeSvgIcon(
    <>
        <path d="M18 5a2 2 0 0 1 2 2v8.526a2 2 0 0 0 .212.897l1.068 2.127a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45l1.068-2.127A2 2 0 0 0 4 15.526V7a2 2 0 0 1 2-2z" />
        <path d="M20.054 15.987H3.946" />
    </>,
);
export const IconMonitor = makeSvgIcon(
    <>
        <rect x="2" y="3" width="20" height="14" rx="2" />
        <path d="M8 21h8" />
        <path d="M12 17v4" />
    </>,
);
export const IconKey = makeSvgIcon(
    <>
        <path d="m2 21 9.6-9.6" />
        <path d="m7.5 15.5 2.3 2.3a1 1 0 0 1 0 1.4l-2.1 2.1a1 1 0 0 1-1.4 0L4 19" />
        <circle cx="15.5" cy="7.5" r="5.5" />
    </>,
);
export const IconLock = makeSvgIcon(
    <>
        <rect x="3" y="11" width="18" height="11" rx="2" />
        <path d="M7 11V7a5 5 0 0 1 10 0v4" />
    </>,
);
export const IconGlobe = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" />
        <path d="M2 12h20" />
    </>,
);
export const IconEarth = makeSvgIcon(
    <>
        <path d="M21.54 15H17a2 2 0 0 0-2 2v4.54" />
        <path d="M7 3.34V5a3 3 0 0 0 3 3a2 2 0 0 1 2 2c0 1.1.9 2 2 2a2 2 0 0 0 2-2c0-1.1.9-2 2-2h3.17" />
        <path d="M11 21.95V18a2 2 0 0 0-2-2a2 2 0 0 1-2-2v-1a2 2 0 0 0-2-2H2.05" />
        <circle cx="12" cy="12" r="10" />
    </>,
);

export function IconAws({ size = 16, className, mono }: IconProps & { mono?: boolean }) {
    return (
        <svg width={size} height={(size * 360) / 599} viewBox="0 0 599 360" className={className} aria-hidden="true">
            <path
                d="M510 0H511Q519 0 524 2Q526 2 530 2Q534 4 536 4Q544 6 548 6Q555 10 556 10Q559 12 562 16Q564 18 564 22V30Q564 38 559 38Q556 38 552 36Q534 28 514 28Q497 28 487 34Q477 40 477 50Q477 58 483 66Q489 72 505 76L534 84Q555 92 564 104Q574 118 574 132Q574 142 569 156Q563 166 554 172Q545 180 532 184Q521 188 504 188Q490 188 473 184Q457 180 450 176Q445 174 444 172Q442 168 443 166V156Q443 150 447 150H451H452Q454 150 455 152Q465 156 477 158Q489 160 502 160Q522 160 530 154Q541 148 541 136Q541 126 536 121Q531 116 515 112L486 102Q464 96 455 82Q445 68 445 52Q445 38 450 30Q455 20 465 14Q476 6 485 4Q496 0 510 0ZM100 0Q134 0 152 18Q168 34 168 66V132H169Q169 142 171 148Q173 154 177 162Q179 166 178 168Q178 170 175 174L162 182Q160 184 157 184Q154 184 151 182Q150 180 144 172Q143 170 141 166Q139 162 138 160Q114 186 79 188Q53 188 39 172Q25 158 25 134Q25 108 43 94Q60 78 91 78Q97 78 113 80Q118 80 125 82Q133 84 135 84V70Q135 46 126 38Q116 28 94 28Q86 28 72 30Q60 32 50 38Q48 38 47 40Q45 40 44 40Q42 42 41 40Q36 40 36 34V24Q36 20 38 18Q40 16 43 14Q53 8 69 4Q86 0 100 0ZM192 6H212Q218 6 219 8Q220 8 223 16L257 148L288 16Q289 10 292 8Q294 6 300 6H315Q322 6 324 8Q327 10 328 16L359 150L393 16Q396 8 397 8Q399 6 405 6H424Q429 6 428 10V14Q428 14 427 18L379 172Q377 178 374 182Q372 184 367 182H349Q343 182 342 182Q339 180 338 172L307 44L277 172Q276 178 273 180Q271 182 265 182H247Q242 182 240 180Q238 178 236 172L189 18Q187 14 187 10Q187 6 192 6ZM99 102Q80 102 69 110Q59 118 60 132Q60 148 66 154Q73 162 88 162Q97 162 108 158Q119 154 127 144Q132 140 134 132Q136 124 136 114V106Q130 104 118 102Q106 102 99 102Z"
                fill="currentColor"
            />
            <path
                d="M555 224Q590 224 596 232Q603 242 593 278Q583 314 559 332Q555 336 552 334Q549 332 551 328Q577 266 568 254Q560 244 492 252Q487 252 486 248Q485 246 490 242Q517 224 555 224ZM4 236Q7 236 9 238Q145 316 306 316Q423 316 532 270Q540 266 544 272Q548 278 541 284Q493 320 428 339Q363 358 299 360Q127 360 2 246Q-1 242 0 240Q0 238 4 236Z"
                fill={mono ? "currentColor" : "#FF9900"}
            />
        </svg>
    );
}

export const IconFocus = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="3" />
        <path d="M3 7V5a2 2 0 0 1 2-2h2" />
        <path d="M17 3h2a2 2 0 0 1 2 2v2" />
        <path d="M21 17v2a2 2 0 0 1-2 2h-2" />
        <path d="M7 21H5a2 2 0 0 1-2-2v-2" />
    </>,
);
export const IconSnip = makeSvgIcon(
    <>
        <path d="M12.034 12.681a.498.498 0 0 1 .647-.647l9 3.5a.5.5 0 0 1-.033.943l-3.444 1.068a1 1 0 0 0-.66.66l-1.067 3.443a.5.5 0 0 1-.943.033z" />
        <path d="M5 3a2 2 0 0 0-2 2" />
        <path d="M19 3a2 2 0 0 1 2 2" />
        <path d="M5 21a2 2 0 0 1-2-2" />
        <path d="M9 3h1" />
        <path d="M9 21h2" />
        <path d="M14 3h1" />
        <path d="M3 9v1" />
        <path d="M21 9v2" />
        <path d="M3 14v1" />
    </>,
);
export const IconPointer = makeSvgIcon(
    <path d="M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z" />,
);
export const IconChevron = makeSvgIcon(<path d="m9 18 6-6-6-6" />);
export const IconBack = makeSvgIcon(<path d="m15 18-6-6 6-6" />);
export const IconPanelLeft = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M9 3v18" />
    </>,
);
export const IconPanelRight = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M15 3v18" />
    </>,
);
export const IconPanelBottom = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M3 15h18" />
    </>,
);
export const IconMic = makeSvgIcon(
    <>
        <path d="M12 19v3" />
        <path d="M19 10v2a7 7 0 0 1-14 0v-2" />
        <rect x="9" y="2" width="6" height="13" rx="3" />
    </>,
);
export const IconMicOff = makeSvgIcon(
    <>
        <path d="M12 19v3" />
        <path d="M15 9.34V5a3 3 0 0 0-5.68-1.33" />
        <path d="M16.95 16.95A7 7 0 0 1 5 12v-2" />
        <path d="M18.89 13.23A7 7 0 0 0 19 12v-2" />
        <path d="m2 2 20 20" />
        <path d="M9 9v3a3 3 0 0 0 5.12 2.12" />
    </>,
);
export const IconCaptions = makeSvgIcon(
    <>
        <rect width="18" height="14" x="3" y="5" rx="2" ry="2" />
        <path d="M7 15h4M15 15h2M7 11h2M13 11h4" />
    </>,
);
export const IconFile = makeSvgIcon(
    <>
        <path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" />
        <path d="M14 2v5a1 1 0 0 0 1 1h5" />
    </>,
);
export const IconTable = makeSvgIcon(
    <>
        <path d="M12 3v18" />
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M3 9h18" />
        <path d="M3 15h18" />
    </>,
);
export const IconClose = makeSvgIcon(
    <>
        <path d="M18 6 6 18" />
        <path d="m6 6 12 12" />
    </>,
);
export const IconArrowUp = makeSvgIcon(
    <>
        <path d="m5 12 7-7 7 7" />
        <path d="M12 19V5" />
    </>,
);
export const IconArrowDown = makeSvgIcon(
    <>
        <path d="M12 5v14" />
        <path d="m19 12-7 7-7-7" />
    </>,
);
/** The arrow of a download, landing on the floor it saves to. */
export const IconDownload = makeSvgIcon(
    <>
        <path d="M12 15V3" />
        <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
        <path d="m7 10 5 5 5-5" />
    </>,
);
export const IconCheck = makeSvgIcon(<path d="M20 6 9 17l-5-5" />);
export const IconWarning = makeSvgIcon(
    <>
        <path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" />
        <path d="M12 9v4" />
        <path d="M12 17h.01" />
    </>,
);
export const IconExclamation = makeSvgIcon(
    <>
        <path d="M12 8L12 12" />
        <path d="M12 16L12.01 16" />
    </>,
);
export const IconInfoMark = makeSvgIcon(
    <>
        <path d="M12 16v-4" />
        <path d="M12 8h.01" />
    </>,
);
export const IconActivity = makeSvgIcon(
    <path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2" />,
);
export const IconInfo = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M12 16v-4" />
        <path d="M12 8h.01" />
    </>,
);
export const IconCircleCheck = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="m8.5 12.5 2.5 2.5 4.5-5" />
    </>,
);
export const IconCircleAlert = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M12 7.5v5" />
        <path d="M12 16.5h.01" />
    </>,
);
export const IconExternal = makeSvgIcon(
    <>
        <path d="M15 3h6v6" />
        <path d="M10 14 21 3" />
        <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
    </>,
);
export const IconCopy = makeSvgIcon(
    <>
        <rect x="8" y="8" width="14" height="14" rx="2" />
        <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
    </>,
);
export const IconCopyPlus = makeSvgIcon(
    <>
        <path d="M15 12v6" />
        <path d="M12 15h6" />
        <rect x="8" y="8" width="14" height="14" rx="2" />
        <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />
    </>,
);
export const IconReply = makeSvgIcon(
    <>
        <path d="M20 18v-2a4 4 0 0 0-4-4H4" />
        <path d="m9 17-5-5 5-5" />
    </>,
);
export const IconWrap = makeSvgIcon(
    <>
        <path d="m16 16-3 3 3 3" />
        <path d="M3 12h14.5a1 1 0 0 1 0 7H13" />
        <path d="M3 19h6" />
        <path d="M3 5h18" />
    </>,
);
export const IconPencil = makeSvgIcon(
    <>
        <path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" />
        <path d="m15 5 4 4" />
    </>,
);
export const IconTrash = makeSvgIcon(
    <>
        <path d="M10 11v6" />
        <path d="M14 11v6" />
        <path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6" />
        <path d="M3 6h18" />
        <path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" />
    </>,
);
export const IconEraser = makeSvgIcon(
    <>
        <path d="M21 21H8a2 2 0 0 1-1.42-.587l-3.994-3.999a2 2 0 0 1 0-2.828l10-10a2 2 0 0 1 2.829 0l5.999 6a2 2 0 0 1 0 2.828L12.834 21" />
        <path d="m5.082 11.09 8.828 8.828" />
    </>,
);
export const IconFolderPlus = makeSvgIcon(
    <>
        <path d="M12 10v6" />
        <path d="M9 13h6" />
        <path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />
    </>,
);
export const IconFilePlus = makeSvgIcon(
    <>
        <path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" />
        <path d="M14 2v5a1 1 0 0 0 1 1h5" />
        <path d="M9 15h6" />
        <path d="M12 18v-6" />
    </>,
);
export const IconCollapseAll = makeSvgIcon(
    <>
        <path d="m7 20 5-5 5 5" />
        <path d="m7 4 5 5 5-5" />
    </>,
);
export const IconStack = makeSvgIcon(
    <>
        <path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z" />
        <path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12" />
        <path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17" />
    </>,
);
export const IconOrg = makeSvgIcon(
    <>
        <path d="M10 12h4" />
        <path d="M10 8h4" />
        <path d="M14 21v-3a2 2 0 0 0-4 0v3" />
        <path d="M6 10H4a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-2" />
        <path d="M6 21V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v16" />
    </>,
);
export const IconBuilding = makeSvgIcon(
    <>
        <path d="M12 10h.01" />
        <path d="M12 14h.01" />
        <path d="M12 6h.01" />
        <path d="M16 10h.01" />
        <path d="M16 14h.01" />
        <path d="M16 6h.01" />
        <path d="M8 10h.01" />
        <path d="M8 14h.01" />
        <path d="M8 6h.01" />
        <path d="M9 22v-3a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3" />
        <rect x="4" y="2" width="16" height="20" rx="2" />
    </>,
);
export const IconHome = makeSvgIcon(
    <>
        <path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8" />
        <path d="M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    </>,
);
export const IconBriefcase = makeSvgIcon(
    <>
        <path d="M16 20V4a2 2 0 0 0-2-2h-4a2 2 0 0 0-2 2v16" />
        <rect x="2" y="6" width="20" height="14" rx="2" />
    </>,
);
export const IconCode = makeSvgIcon(
    <>
        <path d="m18 16 4-4-4-4" />
        <path d="m6 8-4 4 4 4" />
        <path d="m14.5 4-5 16" />
    </>,
);
export const IconFlask = makeSvgIcon(
    <>
        <path d="M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2" />
        <path d="M6.453 15h11.094" />
        <path d="M8.5 2h7" />
    </>,
);
export const IconRocket = makeSvgIcon(
    <>
        <path d="M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5" />
        <path d="M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09" />
        <path d="M9 12a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-6 11a22.4 22.4 0 0 1-4 2z" />
        <path d="M9 12H4s.55-3.03 2-4c1.62-1.08 5 .05 5 .05" />
    </>,
);
export const IconHandOff = makeSvgIcon(
    <>
        <path d="m15 17 5-5-5-5" />
        <path d="M4 18v-2a4 4 0 0 1 4-4h12" />
    </>,
);
export const IconStar = makeSvgIcon(
    <path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z" />,
);
export const IconStarFill = makeSvgIcon(
    <path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.122 2.122 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z" />,
    { fill: "currentColor" },
);
export const IconHeart = makeSvgIcon(
    <path d="M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5" />,
);
export const IconBook = makeSvgIcon(
    <>
        <path d="M12 5v16" />
        <path d="M20.001 19A2 2 0 0022 17V5a2 2 0 00-1.999-2L16 3.002A5 5 0 0012 5a5 5 0 00-4-2H4a2 2 0 00-2 2v12a2 2 0 001.999 2H8a5 5 0 014 2 5 5 0 014-2z" />
    </>,
);
export const IconBolt = makeSvgIcon(
    <path d="M15.914 4a1.5 1.5 0 00-2.474-1.561l-9 9A1.5 1.5 0 005.5 14h4.002a.5.5 0 01.471.666L8.086 20a1.5 1.5 0 002.475 1.56l9-9A1.5 1.5 0 0018.5 10h-3.997a.5.5 0 01-.472-.667z" />,
);
export const IconLeaf = makeSvgIcon(
    <>
        <path d="M11 20a10 10 0 0010-10 25.9 25.9 0 00-1.04-7.281 1 1 0 00-1.755-.325C15.833 5.5 13 5.5 9.8 6.1A7 7 0 0011 20" />
        <path d="M2 21a5 5 0 012.911-4.544C7.613 15.212 8.351 15.24 11 13" />
    </>,
);
export const IconCube = makeSvgIcon(
    <>
        <path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z" />
        <path d="m3.3 7 8.7 5 8.7-5" />
        <path d="M12 22V12" />
    </>,
);
export const IconQr = makeSvgIcon(
    <>
        <rect width="5" height="5" x="3" y="3" rx="1" />
        <rect width="5" height="5" x="16" y="3" rx="1" />
        <rect width="5" height="5" x="3" y="16" rx="1" />
        <path d="M21 16h-3a2 2 0 0 0-2 2v3" />
        <path d="M21 21v.01" />
        <path d="M12 7v3a2 2 0 0 1-2 2H7" />
        <path d="M3 12h.01" />
        <path d="M12 3h.01" />
        <path d="M12 16v.01" />
        <path d="M16 12h1" />
        <path d="M21 12v.01" />
        <path d="M12 21v-1" />
    </>,
);
export const IconServer = makeSvgIcon(
    <>
        <rect x="2" y="2" width="20" height="8" rx="2" />
        <rect x="2" y="14" width="20" height="8" rx="2" />
        <path d="M6 6L6.01 6" />
        <path d="M6 18L6.01 18" />
    </>,
);
export const IconCpu = makeSvgIcon(
    <>
        <path d="M12 20v2" />
        <path d="M12 2v2" />
        <path d="M17 20v2" />
        <path d="M17 2v2" />
        <path d="M2 12h2" />
        <path d="M2 17h2" />
        <path d="M2 7h2" />
        <path d="M20 12h2" />
        <path d="M20 17h2" />
        <path d="M20 7h2" />
        <path d="M7 20v2" />
        <path d="M7 2v2" />
        <rect x="4" y="4" width="16" height="16" rx="2" />
        <rect x="8" y="8" width="8" height="8" rx="1" />
    </>,
);
export const IconMemoryStick = makeSvgIcon(
    <>
        <path d="M12 12v-2" />
        <path d="M12 18v-2" />
        <path d="M16 12v-2" />
        <path d="M16 18v-2" />
        <path d="M2 11h1.5" />
        <path d="M20 18v-2" />
        <path d="M20.5 11H22" />
        <path d="M4 18v-2" />
        <path d="M8 12v-2" />
        <path d="M8 18v-2" />
        <rect x="2" y="6" width="20" height="10" rx="2" />
    </>,
);
export const IconHardDrive = makeSvgIcon(
    <>
        <path d="M10 16h.01" />
        <path d="M2.212 11.577a2 2 0 0 0-.212.896V18a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-5.527a2 2 0 0 0-.212-.896L18.55 5.11A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" />
        <path d="M21.946 12.013H2.054" />
        <path d="M6 16h.01" />
    </>,
);
export const IconTerminal = makeSvgIcon(
    <>
        <path d="m7 11 2-2-2-2" />
        <path d="M11 13h4" />
        <rect x="3" y="3" width="18" height="18" rx="2" />
    </>,
);
export const IconMusic = makeSvgIcon(
    <>
        <path d="M21 16V3a1 1 0 0 0-1.28-.96l-10 2.917a1 1 0 0 0-.72.96V19" />
        <circle cx="18" cy="16" r="3" />
        <circle cx="6" cy="19" r="3" />
    </>,
);
export const IconGrip = makeSvgIcon(
    <>
        <circle cx="9" cy="12" r="1" />
        <circle cx="9" cy="5" r="1" />
        <circle cx="9" cy="19" r="1" />
        <circle cx="15" cy="12" r="1" />
        <circle cx="15" cy="5" r="1" />
        <circle cx="15" cy="19" r="1" />
    </>,
);

export function IconClaude({ size, className }: IconProps) {
    return (
        <Svg size={size} className={className} viewBox="-4 -4 32 32" fill="currentColor">
            <path
                stroke="none"
                d="m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"
            />
        </Svg>
    );
}

export function IconCodex({ size, className }: IconProps) {
    return <img src={codexLogo} width={size ?? 16} height={size ?? 16} className={className} alt="" aria-hidden="true" />;
}

export function IconPi({ size, className }: IconProps) {
    return (
        <svg width={size ?? 16} height={size ?? 16} viewBox="0 0 800 800" fill="currentColor" className={className} aria-hidden="true">
            <path fillRule="evenodd" d="M165.29 165.29H517.36V400H400V517.36H282.65V634.72H165.29ZM282.65 282.65V400H400V282.65Z" />
            <path d="M517.36 400H634.72V634.72H517.36Z" />
        </svg>
    );
}

export function IconOpenCode({ size, className }: IconProps) {
    return (
        <svg width={size ?? 16} height={size ?? 16} viewBox="-50 -50 400 400" fill="currentColor" className={className} aria-hidden="true">
            <g transform="translate(30, 0)">
                <path d="M180 240H60V120H180V240Z" opacity="0.45" />
                <path fillRule="evenodd" d="M180 60H60V240H180V60ZM240 300H0V0H240V300Z" />
            </g>
        </svg>
    );
}

export function IconOmp({ size, className }: IconProps) {
    return <img src={ompLogo} width={size ?? 16} height={size ?? 16} className={className} alt="" aria-hidden="true" />;
}

export function IconGrok({ size, className }: IconProps) {
    return (
        <svg width={size ?? 16} height={size ?? 16} viewBox="-171 -171 1366 1366" fill="currentColor" className={className} aria-hidden="true">
            <path d="M395.479 633.828 735.91 381.105C752.599 368.715 776.454 373.548 784.406 392.792 826.26 494.285 807.561 616.253 724.288 699.996 641.016 783.739 525.151 802.104 419.247 760.277L303.556 814.143C469.49 928.202 670.987 899.995 796.901 773.282 896.776 672.843 927.708 535.937 898.785 412.476L899.047 412.739C857.105 231.37 909.358 158.874 1016.4 10.6326 1018.93 7.11771 1021.47 3.60279 1024 0L883.144 141.651V141.212L395.392 633.916M325.226 695.251C206.128 580.84 226.662 403.776 328.285 301.668 403.431 226.097 526.549 195.254 634.026 240.596L749.454 186.994C728.657 171.88 702.007 155.623 671.424 144.2 533.19 86.9942 367.693 115.465 255.323 228.382 147.234 337.081 113.244 504.215 171.613 646.833 215.216 753.423 143.739 828.818 71.7385 904.916 46.2237 931.893 20.6216 958.87 0 987.429L325.139 695.339" />
        </svg>
    );
}

export function IconMuse({ size, className }: IconProps) {
    return <img src={museLogo} width={size ?? 16} height={size ?? 16} className={className} alt="" aria-hidden="true" />;
}

export function IconAntigravity({ size, className }: IconProps) {
    return <img src={antigravityLogo} width={size ?? 16} height={size ?? 16} className={className} alt="" aria-hidden="true" />;
}

export function IconEmpryo({ size, className }: IconProps) {
    return <img src={empryoLogo} width={size ?? 16} height={size ?? 16} className={className} alt="" aria-hidden="true" />;
}

export function IconHermes({ size, className }: IconProps) {
    return (
        <Svg size={size} className={className} viewBox="-4 -4 32 32" fill="currentColor">
            <g stroke="none" fillRule="evenodd">
                <path d="M5.938 12.835c.127-.039.285.02.373.143.028.038.036.092.046.14.003.014-.02.033-.04.05-.124-.098-.24-.194-.354-.291-.011-.01-.016-.027-.025-.042zM8.396 9.412c.195-.032.39-.06.588-.05a.54.54 0 01.148.026c.202.071.402.147.601.224.028.01.05.036.075.055l-.013.027a9.203 9.203 0 01-.26-.089c-.115-.038-.213-.077-.315-.098-.25-.05-.25-.046-.292-.014l.574.144c.275.139.55.276.823.417.042.022.09.057.107.098.026.06.063.076.117.072.066-.006.132-.017.213-.027l-.04.086c.051.08.142.02.216.064-.074.13-.247.09-.334.199l.061.074-.12.087c0 .106-.038.168-.306.243l.026.085-.196.042.07.124h-.25l-.007.137c-.081-.01-.161-.018-.244-.027l-.053.123c-.027-.008-.052-.011-.073-.023-.067-.038-.128-.056-.195.006-.019.017-.063.014-.093.008-.026-.006-.05-.029-.07-.042-.11.095-.11.095-.208.003-.057.046-.12.074-.186.011-.063.027-.123-.02-.178-.014-.07.007-.097-.035-.133-.07l-.13.033c-.013-.236-.194-.19-.34-.203.005-.072.05-.092.095-.094a.474.474 0 01.159.022c.164.05.32.12.496.138.203.021.405.029.601-.015.265-.059.52-.149.707-.365.049-.056.083-.127.117-.195.019-.038.02-.084-.02-.116a1.397 1.397 0 00-.382-.217c.024.12-.031.182-.115.221 0 .014-.004.025 0 .03.08.115.084.16-.007.267a1.39 1.39 0 01-.218.211.477.477 0 01-.641-.05 1.36 1.36 0 01-.133-.152c-.078-.107-.076-.108-.033-.236-.165-.08-.128-.226-.104-.364.008-.05.028-.096.049-.163-.04.014-.067.017-.087.032a.897.897 0 00-.316.357c-.007.016-.01.034-.02.047-.012.015-.034.038-.045.035-.02-.006-.037-.027-.05-.045-.008-.012-.007-.032-.012-.057h-.126l.053-.172a14.82 14.82 0 00-.039-.049l.11-.284c-.06.026-.091.044-.124.051-.03.007-.064 0-.095 0 0-.031-.01-.07.004-.092.149-.22.305-.428.593-.476z" />
                <path d="M8.06 10.788c-.003-.038-.004-.075.037-.062.016.006.034.048.028.067-.01.04-.038.032-.064-.005z" />
                <path
                    clipRule="evenodd"
                    d="M11.981.009c.226-.012.453-.011.679 0 .247.01.495.024.74.062.401.064.798.157 1.19.273.463.138.92.299 1.356.511a7.31 7.31 0 012.948 2.642c.292.469.536.963.739 1.479.219.556.446 1.11.623 1.683.204.654.329 1.326.458 1.997.097.504.182 1.01.29 1.511.156.722.329 1.44.494 2.16.186.812.4 1.615.63 2.415.102.355.193.713.282 1.072.11.436.202.876.254 1.323.031.278.066.557.073.837a7.56 7.56 0 01-.017.88c-.037.413-.1.818-.226 1.212a5.017 5.017 0 01-.915 1.649l-.13.156.018.023c.043-.023.088-.041.127-.068.2-.138.373-.307.531-.49.4-.46.721-.973.975-1.529a3.59 3.59 0 00.325-1.72c-.024-.424-.097-.834-.3-1.213-.013-.027-.015-.06-.03-.121.05.035.082.048.101.072.107.13.22.258.315.398.33.494.46 1.052.486 1.64a3.75 3.75 0 01-.47 1.97c-.36.655-.887 1.14-1.526 1.506-.193.111-.394.21-.595.308-.157.078-.248.211-.318.365a.522.522 0 00-.033.406.359.359 0 01.013.139c-.005.077-.077.155-.14.162-.054.006-.125-.043-.15-.116a1.206 1.206 0 01-.06-.233c-.04-.314-.155-.6-.308-.87a3.906 3.906 0 00-.73-.91 2.129 2.129 0 00-.897-.524 4.093 4.093 0 00-.692-.131c-.075-.008-.15-.04-.22.01.18.06.363.11.538.18.434.173.82.43 1.18.728.308.255.58.543.794.884.098.155.186.315.227.496.027.123.042.25.067.375.013.062-.002.109-.053.144-.047.033-.122.034-.163-.01a.455.455 0 01-.08-.14c-.03-.073-.038-.159-.078-.225a7.314 7.314 0 00-1.423-1.664c-.16-.137-.329-.26-.537-.323-.376-.114-.753-.203-1.15-.154-.213.025-.427.032-.64.053a1.6 1.6 0 00-.736.278 5.14 5.14 0 00-.834.72c-.329.342-.642.699-.955 1.055-.136.155-.264.319-.314.531a5.227 5.227 0 00-.012.051.096.096 0 01-.09.076h-.31c-.046 0-.082-.048-.072-.094.023-.108.045-.216.07-.324.075-.325.19-.635.368-.917.024-.039.04-.088.104-.08l.01.049.027.077c.28-.435.571-.834.996-1.135.283-.204.584-.378.89-.55a.196.196 0 00-.098-.002c-.162.043-.325.084-.485.134-.402.124-.764.33-1.11.566-.147.1-.298.193-.414.333a7.314 7.314 0 00-1.07 1.767.845.845 0 00-.04.12.075.075 0 01-.072.056h-.494c-.04 0-.062-.051-.036-.082.123-.14.246-.282.377-.415.275-.281.58-.532.777-.884.027-.048.063-.09.095-.135.238-.333.54-.607.818-.902.082-.086.175-.16.26-.24.029-.027.053-.057.079-.085l-.018-.025-.135.041c-.034.017-.07.031-.102.05-.248.144-.494.292-.743.433-.408.23-.825.439-1.209.711-.281.2-.591.358-.889.533-.02.012-.044.015-.08.028-.015-.135.143-.201.108-.336-.033.014-.064.02-.085.038-.111.096-.227.19-.328.296-.148.157-.284.325-.425.488-.125.143-.25.286-.373.431A.153.153 0 019.89 24H8.762a.316.316 0 00.016-.042c.028-.09.085-.172.083-.28-.091-.018-.162.001-.212.077a4.45 4.45 0 00-.136.215c-.01.016-.024.03-.042.03h-.093c-.019 0-.029-.022-.017-.037.071-.088.14-.178.209-.268.001-.002-.006-.012-.012-.024-.014.004-.03.006-.045.013-.176.09-.352.181-.527.274a.363.363 0 01-.168.042H5.202c-.026 0-.039-.036-.019-.053.21-.178.402-.374.558-.605.335-.496.538-1.047.667-1.629.004-.02-.003-.043-.006-.091-.037.048-.059.072-.076.1a1.943 1.943 0 01-.334.415c-.28.258-.59.448-.983.464-.297.012-.588 0-.865-.127-.46-.21-.722-.57-.794-1.072-.025-.17-.017-.171-.182-.219A3.513 3.513 0 011.97 20.6a2.286 2.286 0 01-.808-1.13 3.569 3.569 0 01-.16-1.245c.002-.034.016-.067.024-.1.032.023.046.043.05.066.033.153.059.308.096.46.086.355.257.664.516.92.258.256.571.419.91.532.358.118.717.138 1.07-.016a1.89 1.89 0 00.621-.452c.328-.348.533-.76.648-1.223.009-.034.005-.071.007-.11-.015.006-.026.006-.03.011-.031.05-.064.1-.093.152-.284.502-.679.887-1.196 1.135-.351.17-.718.255-1.11.159a1.607 1.607 0 01-.971-.64 2.006 2.006 0 01-.368-.924 2.903 2.903 0 01.02-.886c.05-.439.466-1.17.742-1.271-.02.063-.035.112-.053.16-.043.116-.097.227-.13.345a1.901 1.901 0 00-.05.82c.033.212.09.416.204.6.147.236.346.407.62.465.11.023.225.014.338.018a.576.576 0 00.386-.131c.164-.128.282-.292.366-.481.168-.375.24-.777.309-1.179.05-.296.093-.594.133-.893.039-.281.071-.563.104-.845.026-.232.048-.464.074-.696.024-.228.052-.455.076-.683.024-.227.047-.455.069-.683.013-.14.022-.28.034-.42l.037-.417c.022-.25.041-.5.065-.748.008-.082-.02-.132-.09-.177a2.46 2.46 0 01-.492-.418c-.1-.109-.188-.228-.282-.342-.035-.042-.056-.097-.116-.118a2.084 2.084 0 00.275.597c.06.092.131.176.196.265.063.086.182.115.234.226-.028.003-.046.01-.06.006a4.74 4.74 0 01-.22-.057 2.71 2.71 0 01-1.287-.819c-.435-.487-.656-1.076-.71-1.723a5.206 5.206 0 01.014-1.06c.072-.602.22-1.186.45-1.745.155-.376.338-.741.526-1.102.205-.393.466-.75.765-1.076.512-.559 1.104-1.024 1.726-1.448.717-.49 1.478-.898 2.277-1.233C8.244.828 8.767.632 9.31.494c.655-.166 1.31-.33 1.982-.415.229-.03.458-.058.688-.07zm-1.847 22.82c-.07.06-.147.111-.207.18-.238.27-.464.549-.668.869l-.044.108a.177.177 0 00.093-.057c.174-.19.351-.378.519-.574.104-.122.195-.255.288-.386.024-.034.03-.08.046-.12l-.027-.02zm1.65-3.695a5.51 5.51 0 00-.653.593l-.37.386a.963.963 0 01-.377.25 1.372 1.372 0 01-.467.09c-.044 0-.087.006-.151.012.028.058.043.097.064.131.15.242.301.482.45.724.136.22.276.438.399.666.068.125.105.267.156.404.077.027.14-.018.202-.048.29-.135.579-.274.867-.412.213-.101.437-.186.636-.31.347-.215.68-.455 1.018-.685.015-.01.026-.028.042-.046-.023-.019-.038-.037-.056-.044-.287-.111-.527-.3-.77-.482a5.319 5.319 0 01-.506-.42 1.757 1.757 0 01-.41-.653c-.019-.049-.045-.095-.075-.156zm-5.847.264c-.06.096-.097.194-.132.293a3.38 3.38 0 01-.555 1.01c-.2.25-.455.412-.762.493-.23.06-.464.076-.7.07-.048-.002-.097.002-.158.005.016.04.021.066.035.085.1.145.23.246.4.295.157.046.316.034.498.023.181-.037.343-.115.485-.234.238-.199.402-.454.536-.732.175-.363.264-.751.342-1.144.01-.053.008-.11.011-.164zm14.945-4.586c.008.029.016.057.027.107.024.155.051.31.072.464.03.219.067.437.078.657.017.344.027.689-.014 1.033-.037.315-.063.633-.116.946a6.153 6.153 0 01-.46 1.518c-.008.018-.01.039-.02.082.047-.03.077-.042.098-.064.085-.083.17-.167.248-.255.271-.305.458-.66.596-1.043.18-.498.228-1.011.145-1.531-.103-.65-.33-1.263-.597-1.881a9.055 9.055 0 00-.024-.055l-.033.022zM5.797 8.29a.26.26 0 00.018.153c.124.251.25.501.379.75.025.049.066.09.03.163-.284.06-.578.119-.88.255.059.038.097.06.132.087.042.032.112.058.09.12-.01.033-.075.048-.117.072.017.01.043.021.067.036.166.102.33.207.447.368.138.192.229.404.188.644-.079.469-.306.85-.69 1.132-.054.04-.106.083-.161.122a.243.243 0 00-.103.245.77.77 0 00.055.195c.083.196.22.35.375.492.083.076.159.164.222.257a.37.37 0 01.025.377c-.023.05-.05.099-.076.148-.03.06-.028.111.022.162.041.042.08.089.112.138.038.058.078.079.147.05a.486.486 0 01.333-.006c.16.046.302.126.444.21.13.077.264.149.4.219.067.035.14.05.219.026.071-.022.124.01.145.076.02.064-.003.108-.074.139-.07.03-.137.063-.209.088-.1.035-.201.073-.314.077-.013-.107.11-.088.127-.159-.206-.126-.643-.145-.801-.034.063.112.035.21-.096.313-.13-.1-.025-.202.002-.3a.209.209 0 00-.249.17c-.015.101.067.216.178.224.108.007.218-.005.326-.012.06-.005.12-.027.199 0-.103.123-.248.127-.357.19.002.05.07.086.019.131-.053.048-.095-.001-.132-.03-.08-.063-.16-.126-.231-.197a.474.474 0 01-.157-.311.52.52 0 00-.043-.172c-.032-.074-.032-.137.033-.19-.018-.03-.028-.053-.045-.072a1.222 1.222 0 01-.196-.369c-.053-.137-.046-.264.048-.381.024-.03.05-.06.064-.095a.664.664 0 00.047-.168c.017-.165-.064-.287-.182-.387-.186-.156-.36-.322-.46-.551-.005-.011-.024-.017-.037-.026-.011.017-.024.027-.025.038-.019.185-.045.37-.052.557-.014.377.058.743.162 1.104.118.41.289.798.488 1.173.267.502.537 1.002.812 1.5.055.098.13.189.208.27.198.202.452.272.724.273.202 0 .404-.006.605-.026.295-.03.59-.073.884-.113.183-.025.365-.057.548-.08.21-.026.38.073.522.21.16.156.305.327.447.5.22.265.397.56.554.867.05.098.07.1.147.03.13-.121.26-.242.394-.36.067-.059.088-.12.067-.213a3.535 3.535 0 01-.085-.796c.002-.157.006-.314.018-.471.015-.224.03-.45.06-.672a59.114 59.114 0 01.362-2.298c.087-.493.182-.984.268-1.477.06-.347.118-.694.162-1.043.034-.273.055-.55.063-.825.011-.332.003-.665.002-.998 0-.077.004-.155-.01-.23-.028-.142-.01-.155-.162-.19a5.826 5.826 0 00-.607-.107c-.146-.018-.207-.053-.221-.19-.006-.049-.025-.098-.041-.146-.009-.025-.024-.048-.046-.09l-.025.264c-.009.096-.029.116-.127.115-.055 0-.11-.008-.164-.008-.476 0-.952-.008-1.426.032-.095.008-.173-.015-.226-.103-.04-.066-.088-.126-.134-.186-.063-.084-.086-.093-.182-.06-.195.068-.388.138-.582.21a2.71 2.71 0 00-.675.394.986.986 0 01-.323.168c-.033.01-.07.008-.127.013.02-.066.024-.114.047-.15.064-.105.135-.205.205-.306.023-.033.049-.063.073-.095l-.015-.023-.201.037c-.146.04-.296.07-.437.122-.148.053-.266.023-.386-.072a3.623 3.623 0 01-.733-.786l-.093-.132zm8.592 8.963l-.147.09c-.22.134-.44.266-.659.402-.093.058-.184.12-.27.188-.085.07-.124.161-.072.272.047.1.093.2.147.294.047.08.124.138.213.147.11.01.228.012.336-.012.217-.05.372-.205.528-.357a.291.291 0 00.087-.308c-.046-.18-.079-.365-.118-.547-.011-.052-.027-.103-.045-.169zm-.257-2.409c-.12.291-.205.597-.325.91-.151.433-.294.87-.435 1.323.036-.01.054-.01.067-.018.261-.16.522-.324.785-.484.054-.033.071-.078.065-.138-.012-.13-.024-.262-.034-.393l-.068-.886c-.008-.103-.02-.206-.029-.31-.009 0-.017-.002-.026-.004zm3.081-8.13l.099.285c.08.231.159.463.24.714l.58 1.952c.187.63.372 1.262.558 1.893.114.382.235.762.343 1.146.072.257.126.519.186.799.044.206.087.413.127.64.034.106.023.226.077.325l.025-.006-.068-.362c-.038-.206-.077-.412-.113-.638-.015-.07-.029-.141-.046-.211-.095-.396-.177-.796-.29-1.187-.196-.685-.413-1.364-.618-2.046-.165-.549-.322-1.1-.488-1.648-.069-.227-.15-.45-.226-.695l-.117-.336c-.037-.107-.075-.216-.115-.322-.04-.106-.084-.21-.127-.314a7.558 7.558 0 01-.027.01z"
                />
            </g>
        </Svg>
    );
}

const AGENT_ICONS: Partial<Record<AgentType, (props: IconProps) => ReactNode>> = {
    claude: IconClaude,
    codex: IconCodex,
    hermes: IconHermes,
    pi: IconPi,
    opencode: IconOpenCode,
    omp: IconOmp,
    grok: IconGrok,
    muse: IconMuse,
    antigravity: IconAntigravity,
    empryo: IconEmpryo,
};

export function AgentIcon({ type, size, className }: { type: AgentType; size?: number; className?: string }) {
    const Icon = AGENT_ICONS[type];
    return Icon ? <Icon size={size} className={className} /> : null;
}

export function IconRundeck({ size = 14, className }: IconProps) {
    return (
        <svg
            xmlns="http://www.w3.org/2000/svg"
            width={size}
            height={size}
            viewBox="45.359 114.637 60.122 58.576"
            className={className}
            aria-hidden="true">
            <path
                d="M46.83 113.864l7.608 12.01H92.5l-7.543-12.01zm15.26 23.98l3.684 5.754-3.968 6.32h38.4l3.815-6.017-3.815-5.907h-38.04zm-7.826 24.13l-7.455 11.77v.24h38.148l7.564-12.012z"
                fill="#f91629"
            />
        </svg>
    );
}

export const IconCommit = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="3" />
        <path d="M3 12L9 12" />
        <path d="M15 12L21 12" />
    </>,
);

export const IconListTodo = makeSvgIcon(
    <>
        <rect x="3" y="5" width="6" height="6" rx="1" />
        <path d="m3 17 2 2 4-4" />
        <path d="M13 6h8" />
        <path d="M13 12h8" />
        <path d="M13 18h8" />
    </>,
);

export const IconCircleMoving = makeSvgIcon(<path d="M21 12a9 9 0 1 1-6.219-8.56" />);

export const IconCircleDashed = makeSvgIcon(
    <>
        <path d="M10.1 2.182a10 10 0 0 1 3.8 0" />
        <path d="M13.9 21.818a10 10 0 0 1-3.8 0" />
        <path d="M17.609 3.721a10 10 0 0 1 2.69 2.7" />
        <path d="M2.182 13.9a10 10 0 0 1 0-3.8" />
        <path d="M20.279 17.609a10 10 0 0 1-2.7 2.69" />
        <path d="M21.818 10.1a10 10 0 0 1 0 3.8" />
        <path d="M3.721 6.391a10 10 0 0 1 2.7-2.69" />
        <path d="M6.391 20.279a10 10 0 0 1-2.69-2.7" />
    </>,
);

export const IconCircleSlash = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="M9 15L15 9" />
    </>,
);

export const IconPush = makeSvgIcon(
    <>
        <path d="M5 3h14" />
        <path d="m18 13-6-6-6 6" />
        <path d="M12 7v14" />
    </>,
);

export const IconPullRequest = makeSvgIcon(
    <>
        <circle cx="18" cy="18" r="3" />
        <circle cx="6" cy="6" r="3" />
        <path d="M13 6h3a2 2 0 0 1 2 2v7" />
        <path d="M6 9L6 21" />
    </>,
);

export const IconIssue = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="1" />
        <circle cx="12" cy="12" r="10" />
    </>,
);

export const IconSettings = makeSvgIcon(
    <>
        <path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" />
        <circle cx="12" cy="12" r="3" />
    </>,
);
export const IconWrench = makeSvgIcon(
    <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z" />,
);
export const IconMove = makeSvgIcon(
    <>
        <path d="M12 2v20" />
        <path d="m15 19-3 3-3-3" />
        <path d="m19 9 3 3-3 3" />
        <path d="M2 12h20" />
        <path d="m5 9-3 3 3 3" />
        <path d="m9 5 3-3 3 3" />
    </>,
);
export const IconLogLines = makeSvgIcon(
    <>
        <path d="M3 5h1" />
        <path d="M3 12h1" />
        <path d="M3 19h1" />
        <path d="M8 5h1" />
        <path d="M8 12h1" />
        <path d="M8 19h1" />
        <path d="M13 5h8" />
        <path d="M13 12h8" />
        <path d="M13 19h8" />
    </>,
);
/** A page shown inside a reply: a frame with a header band. */
export const IconPanel = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M3 9h18" />
    </>,
);
export const IconClick = makeSvgIcon(
    <>
        <path d="M14 4.1 12 6" />
        <path d="m5.1 8-2.9-.8" />
        <path d="m6 12-1.9 2" />
        <path d="M7.2 2.2 8 5.1" />
        <path d="M9.037 9.69a.498.498 0 0 1 .653-.653l11 4.5a.5.5 0 0 1-.074.949l-4.349 1.041a1 1 0 0 0-.74.739l-1.04 4.35a.5.5 0 0 1-.95.074z" />
    </>,
);
export const IconText = makeSvgIcon(
    <>
        <path d="M12 4v16" />
        <path d="M4 7V5a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v2" />
        <path d="M9 20h6" />
    </>,
);
export const IconClipboardPaste = makeSvgIcon(
    <>
        <path d="M11 14h10" />
        <path d="M16 4h2a2 2 0 0 1 2 2v1.344" />
        <path d="m17 18 4-4-4-4" />
        <path d="M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 1.793-1.113" />
        <rect x="8" y="2" width="8" height="4" rx="1" />
    </>,
);
export const IconTextSelect = makeSvgIcon(
    <>
        <path d="M14 21h1" />
        <path d="M14 3h1" />
        <path d="M19 3a2 2 0 0 1 2 2" />
        <path d="M21 14v1" />
        <path d="M21 19a2 2 0 0 1-2 2" />
        <path d="M21 9v1" />
        <path d="M3 14v1" />
        <path d="M3 9v1" />
        <path d="M5 21a2 2 0 0 1-2-2" />
        <path d="M5 3a2 2 0 0 0-2 2" />
        <path d="M7 12h10" />
        <path d="M7 16h6" />
        <path d="M7 8h8" />
        <path d="M9 21h1" />
        <path d="M9 3h1" />
    </>,
);
export const IconKeyboard = makeSvgIcon(
    <>
        <path d="M10 8h.01" />
        <path d="M12 12h.01" />
        <path d="M14 8h.01" />
        <path d="M16 12h.01" />
        <path d="M18 8h.01" />
        <path d="M6 8h.01" />
        <path d="M7 16h10" />
        <path d="M8 12h.01" />
        <rect x="2" y="4" width="20" height="16" rx="2" />
    </>,
);
export const IconSteps = makeSvgIcon(
    <>
        <path d="M11 5h10" />
        <path d="M11 12h10" />
        <path d="M11 19h10" />
        <path d="M4 4h1v5" />
        <path d="M4 9h2" />
        <path d="M6.5 20H3.4c0-1 2.6-1.925 2.6-3.5a1.5 1.5 0 0 0-2.6-1.02" />
    </>,
);
export const IconUpload = makeSvgIcon(
    <>
        <path d="M12 3v12" />
        <path d="m17 8-5-5-5 5" />
        <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
    </>,
);
export const IconMessage = makeSvgIcon(
    <path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" />,
);
export const IconResize = makeSvgIcon(
    <>
        <path d="M15 3h6v6" />
        <path d="m21 3-7 7" />
        <path d="m3 21 7-7" />
        <path d="M9 21H3v-6" />
    </>,
);
export const IconMinimize = makeSvgIcon(
    <>
        <path d="m14 10 7-7" />
        <path d="M20 10h-6V4" />
        <path d="m3 21 7-7" />
        <path d="M4 14h6v6" />
    </>,
);
export const IconMouse = makeSvgIcon(
    <>
        <rect x="5" y="2" width="14" height="20" rx="7" />
        <path d="M12 6v4" />
    </>,
);
export const IconNetwork = makeSvgIcon(
    <>
        <path d="m3 16 4 4 4-4" />
        <path d="M7 20V4" />
        <path d="m21 8-4-4-4 4" />
        <path d="M17 4v16" />
    </>,
);
export const IconHighlighter = makeSvgIcon(
    <>
        <path d="m9 11-6 6v3h9l3-3" />
        <path d="m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4" />
    </>,
);
export const IconRecord = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <circle cx="12" cy="12" r="2" />
    </>,
);
export const IconBell = makeSvgIcon(
    <>
        <path d="M10.268 21a2 2 0 0 0 3.464 0" />
        <path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" />
    </>,
);
export const IconVolume = makeSvgIcon(
    <>
        <path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z" />
        <path d="M16 9a5 5 0 0 1 0 6" />
        <path d="M19.364 18.364a9 9 0 0 0 0-12.728" />
    </>,
);
export const IconGauge = makeSvgIcon(
    <>
        <path d="m12 14 4-4" />
        <path d="M3.34 19a10 10 0 1 1 17.32 0" />
    </>,
);
export const IconHourglass = makeSvgIcon(
    <>
        <path d="M5 22h14" />
        <path d="M5 2h14" />
        <path d="M17 22v-4.172a2 2 0 0 0-.586-1.414L12 12l-4.414 4.414A2 2 0 0 0 7 17.828V22" />
        <path d="M7 2v4.172a2 2 0 0 0 .586 1.414L12 12l4.414-4.414A2 2 0 0 0 17 6.172V2" />
    </>,
);
export const IconFlame = makeSvgIcon(
    <path d="M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z" />,
);
export const IconSnowflake = makeSvgIcon(
    <>
        <path d="m10 20-1.25-2.5L6 18" />
        <path d="M10 4 8.75 6.5 6 6" />
        <path d="m14 20 1.25-2.5L18 18" />
        <path d="m14 4 1.25 2.5L18 6" />
        <path d="m17 21-3-6h-4" />
        <path d="m17 3-3 6 1.5 3" />
        <path d="M2 12h6.5L10 9" />
        <path d="m20 10-1.5 2 1.5 2" />
        <path d="M22 12h-6.5L14 15" />
        <path d="m4 10 1.5 2L4 14" />
        <path d="m7 21 3-6-1.5-3" />
        <path d="m7 3 3 6h4" />
    </>,
);
export const IconTabs = makeSvgIcon(
    <>
        <rect x="2" y="4" width="20" height="16" rx="2" />
        <path d="M10 4v4" />
        <path d="M2 8h20" />
        <path d="M6 4v4" />
    </>,
);
export const IconPresentation = makeSvgIcon(
    <>
        <path d="M2 3h20" />
        <path d="M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3" />
        <path d="m7 21 5-5 5 5" />
    </>,
);
export const IconChartColumn = makeSvgIcon(
    <>
        <path d="M5 21v-6" />
        <path d="M12 21V3" />
        <path d="M19 21V9" />
    </>,
);
export const IconPuzzle = makeSvgIcon(
    <path d="M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z" />,
);
export const IconTap = makeSvgIcon(
    <>
        <path d="M22 14a8 8 0 0 1-8 8" />
        <path d="M18 11v-1a2 2 0 0 0-2-2a2 2 0 0 0-2 2" />
        <path d="M14 10V9a2 2 0 0 0-2-2a2 2 0 0 0-2 2v1" />
        <path d="M10 9.5V4a2 2 0 0 0-2-2a2 2 0 0 0-2 2v10" />
        <path d="M18 11a2 2 0 1 1 4 0v3a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.86-5.99-2.34l-3.6-3.6a2 2 0 0 1 2.83-2.82L7 15" />
    </>,
);
export const IconSwipe = makeSvgIcon(
    <>
        <path d="M18 8L22 12L18 16" />
        <path d="M2 12H22" />
    </>,
);
export const IconHomeButton = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <rect x="9" y="9" width="6" height="6" rx="1" />
    </>,
);
export const IconLink = makeSvgIcon(
    <>
        <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
        <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
    </>,
);
export const IconUnlink = makeSvgIcon(
    <>
        <path d="m18.84 12.25 1.72-1.71h-.02a5.004 5.004 0 0 0-.12-7.07 5.006 5.006 0 0 0-6.95 0l-1.72 1.71" />
        <path d="m5.17 11.75-1.71 1.71a5.004 5.004 0 0 0 .12 7.07 5.006 5.006 0 0 0 6.95 0l1.71-1.71" />
        <path d="M8 2L8 5" />
        <path d="M2 8L5 8" />
        <path d="M16 19L16 22" />
        <path d="M19 16L22 16" />
    </>,
);
export const IconTouchPath = makeSvgIcon(
    <>
        <circle cx="19" cy="5" r="2" />
        <circle cx="5" cy="19" r="2" />
        <path d="M5 17A12 12 0 0 1 17 5" />
    </>,
);
export const IconPinch = makeSvgIcon(
    <>
        <path d="m14 10 7-7" />
        <path d="M20 10h-6V4" />
        <path d="m3 21 7-7" />
        <path d="M4 14h6v6" />
    </>,
);
/** Moving an issue on to another status. */
export const IconStatus = makeSvgIcon(
    <>
        <circle cx="12" cy="12" r="10" />
        <path d="m12 16 4-4-4-4" />
        <path d="M8 12h8" />
    </>,
);
export const IconSquarePlus = makeSvgIcon(
    <>
        <rect x="3" y="3" width="18" height="18" rx="2" />
        <path d="M8 12h8" />
        <path d="M12 8v8" />
    </>,
);
export const IconWorkflow = makeSvgIcon(
    <>
        <rect x="3" y="3" width="8" height="8" rx="2" />
        <path d="M7 11v4a2 2 0 0 0 2 2h4" />
        <rect x="13" y="13" width="8" height="8" rx="2" />
    </>,
);
/** A trace's spans, each starting where the one above it called it. */
export const IconWaterfall = makeSvgIcon(
    <>
        <path d="M6 5h12" />
        <path d="M4 12h10" />
        <path d="M12 19h8" />
    </>,
);
export const IconDashboard = makeSvgIcon(
    <>
        <rect x="3" y="3" width="7" height="9" rx="1" />
        <rect x="14" y="3" width="7" height="5" rx="1" />
        <rect x="14" y="12" width="7" height="9" rx="1" />
        <rect x="3" y="16" width="7" height="5" rx="1" />
    </>,
);
export const IconArrowLeft = makeSvgIcon(
    <>
        <path d="m12 19-7-7 7-7" />
        <path d="M19 12H5" />
    </>,
);
export const IconArrowRight = makeSvgIcon(
    <>
        <path d="M5 12h14" />
        <path d="m12 5 7 7-7 7" />
    </>,
);
export const IconLightbulb = makeSvgIcon(
    <>
        <path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5" />
        <path d="M9 18h6" />
        <path d="M10 22h4" />
    </>,
);
export const IconForward = makeSvgIcon(
    <>
        <path d="m15 17 5-5-5-5" />
        <path d="M4 18v-2a4 4 0 0 1 4-4h12" />
    </>,
);
export const IconMinus = makeSvgIcon(<path d="M5 12h14" />);
export const IconTablet = makeSvgIcon(
    <>
        <rect x="4" y="2" width="16" height="20" rx="2" />
        <path d="M12 18L12.01 18" />
    </>,
);
export const IconViewport = makeSvgIcon(
    <>
        <path d="M18 8V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h8" />
        <path d="M10 19v-3.96 3.15" />
        <path d="M7 19h5" />
        <rect x="16" y="12" width="6" height="10" rx="2" />
    </>,
);
export const IconSparkle = makeSvgIcon(
    <path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z" />,
    { fill: "currentColor" },
);
export const IconBoltFill = makeSvgIcon(
    <path d="M15.914 4a1.5 1.5 0 00-2.474-1.561l-9 9A1.5 1.5 0 005.5 14h4.002a.5.5 0 01.471.666L8.086 20a1.5 1.5 0 002.475 1.56l9-9A1.5 1.5 0 0018.5 10h-3.997a.5.5 0 01-.472-.667z" />,
    { fill: "currentColor" },
);
export const IconSort = makeSvgIcon(
    <>
        <path d="m3 16 4 4 4-4" />
        <path d="M7 20V4" />
        <path d="m21 8-4-4-4 4" />
        <path d="M17 4v16" />
    </>,
);
export const IconExpandAll = makeSvgIcon(
    <>
        <path d="m7 15 5 5 5-5" />
        <path d="m7 9 5-5 5 5" />
    </>,
);
export const IconTag = makeSvgIcon(
    <>
        <path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z" />
        <circle cx="7.5" cy="7.5" r=".5" />
    </>,
);
export const IconStash = makeSvgIcon(
    <>
        <rect x="2" y="3" width="20" height="5" rx="1" />
        <path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" />
        <path d="M10 12h4" />
    </>,
);
export const IconCheckout = makeSvgIcon(
    <>
        <path d="M17 12H3" />
        <path d="m11 18 6-6-6-6" />
        <path d="M21 5v14" />
    </>,
);
export const IconFetch = makeSvgIcon(
    <>
        <path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8" />
        <path d="M21 3v5h-5" />
    </>,
);
export const IconPull = makeSvgIcon(
    <>
        <path d="M12 17V3" />
        <path d="m6 11 6 6 6-6" />
        <path d="M19 21H5" />
    </>,
);
export const IconActions = makeSvgIcon(
    <>
        <path d="M9 9.003a1 1 0 0 1 1.517-.859l4.997 2.997a1 1 0 0 1 0 1.718l-4.997 2.997A1 1 0 0 1 9 14.996z" />
        <circle cx="12" cy="12" r="10" />
    </>,
);
export const IconCreditCard = makeSvgIcon(
    <>
        <rect width="20" height="14" x="2" y="5" rx="2" />
        <path d="M2 10h20" />
        <path d="M6 14h2" />
    </>,
);
export const IconScrollText = makeSvgIcon(
    <>
        <path d="M15 12h-5" />
        <path d="M15 8h-5" />
        <path d="M19 17V5a2 2 0 0 0-2-2H4" />
        <path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3" />
    </>,
);
export const IconShieldCheck = makeSvgIcon(
    <>
        <path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" />
        <path d="m9 12 2 2 4-4" />
    </>,
);
export const IconUsers = makeSvgIcon(
    <>
        <path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" />
        <path d="M16 3.128a4 4 0 0 1 0 7.744" />
        <path d="M22 21v-2a4 4 0 0 0-3-3.87" />
        <circle cx="9" cy="7" r="4" />
    </>,
);
export const IconUndo = makeSvgIcon(
    <>
        <path d="M9 14 4 9l5-5" />
        <path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11" />
    </>,
);
export const IconMail = makeSvgIcon(
    <>
        <path d="m22 7-8.991 5.727a2 2 0 0 1-2.009 0L2 7" />
        <rect x="2" y="4" width="20" height="16" rx="2" />
    </>,
);
