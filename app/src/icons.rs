use std::borrow::Cow;
use std::future::Future;
use std::sync::Arc;

use gpui_kit::{
    size, App, Asset, AssetSource, DevicePixels, ImageCacheError, ImageSource, ImgResourceLoader,
    RenderImage, Resource, Result, SharedString, SvgSize,
};

macro_rules! icons {
    ($($icon:ident => $file:literal),* $(,)?) => {
        /// Every icon the app draws, from icons.mjs's SVGs.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon { $($icon),* }

        impl Icon {
            /// The icon drawn from `assets/icons/{file}.svg`, as the core names our tools' icons.
            pub fn named(file: &str) -> Option<Icon> {
                match file {
                    $($file => Some(Icon::$icon),)*
                    "agents" => Some(Icon::Agent),
                    _ => None,
                }
            }

            pub fn path(self) -> &'static str {
                match self { $(Icon::$icon => concat!("icons/", $file, ".svg")),* }
            }

            pub fn svg(self) -> &'static [u8] {
                match self { $(Icon::$icon => include_bytes!(concat!("../assets/icons/", $file, ".svg"))),* }
            }

            /// Whether it has colours of its own, rather than drawing in the text's.
            pub fn is_picture(self) -> bool {
                match self { $(Icon::$icon => const { !tints(include_bytes!(concat!("../assets/icons/", $file, ".svg"))) }),* }
            }
        }

        const FILES: &[(&str, &[u8])] = &[
            $((concat!("icons/", $file, ".svg"), include_bytes!(concat!("../assets/icons/", $file, ".svg")))),*
        ];
    };
}

icons!(
    Actions => "actions",
    Activity => "activity",
    Agent => "agent",
    Archive => "archive",
    ArrowDown => "arrow-down",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    Lightbulb => "lightbulb",
    Forward => "forward",
    ArrowUp => "arrow-up",
    Aws => "aws",
    BatteryBolt => "battery-bolt",
    BatteryBoltGap => "battery-bolt-gap",
    Board => "board",
    Bitbucket => "bitbucket",
    Bolt => "bolt",
    BoltFill => "bolt-fill",
    Book => "book",
    Bookmark => "bookmark",
    Briefcase => "briefcase",
    Building => "building",
    Camera => "camera",
    Captions => "captions",
    Video => "video",
    ChartColumn => "chart-column",
    Check => "check",
    Grip => "grip",
    Checkout => "checkout",
    Bug => "bug",
    Chevron => "chevron",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    Claude => "claude",
    Click => "click",
    Clock => "clock",
    History => "history",
    Close => "close",
    Cloudflare => "cloudflare",
    Code => "code",
    Codex => "codex",
    CollapseAll => "collapse-all",
    Columns2 => "columns-2",
    Command => "command",
    Contrast => "contrast",
    Commit => "commit",
    ListTodo => "list-todo",
    CircleMoving => "circle-moving",
    CircleDashed => "circle-dashed",
    CircleSlash => "circle-slash",
    Copy => "copy",
    CopyPlus => "copy-plus",
    CreditCard => "credit-card",
    Cube => "cube",
    Dashboard => "dashboard",
    Database => "database",
    Discord => "discord",
    Download => "download",
    Earth => "earth",
    Editor => "editor",
    ExpandAll => "expand-all",
    ExternalLink => "external-link",
    Eye => "eye",
    EyeOff => "eye-off",
    Fetch => "fetch",
    File => "file",
    FilePlus => "file-plus",
    Fingerprint => "fingerprint",
    Flask => "flask",
    Focus => "focus",
    Snip => "snip",
    Folder => "folder",
    FolderPlus => "folder-plus",
    Forgejo => "forgejo",
    Git => "git",
    Gitea => "gitea",
    Github => "github",
    Gitlab => "gitlab",
    Globe => "globe",
    FileText => "file-text",
    Googleplay => "googleplay",
    Hand => "hand",
    HandOff => "hand-off",
    Heart => "heart",
    Highlighter => "highlighter",
    Home => "home",
    HomeButton => "home-button",
    Hourglass => "hourglass",
    Flame => "flame",
    Snowflake => "snowflake",
    Bell => "bell",
    Gauge => "gauge",
    Volume => "volume",
    Image => "image",
    LayoutGrid => "layout-grid",
    Library => "library",
    Inbox => "inbox",
    Issue => "issue",
    Issues => "issues",
    Jira => "jira",
    Key => "key",
    Keyboard => "keyboard",
    Laptop => "laptop",
    Leaf => "leaf",
    Linear => "linear",
    Link => "link",
    Lock => "lock",
    LogIn => "log-in",
    LogLines => "log-lines",
    LogOut => "log-out",
    Logo => "logo",
    MarkCancelled => "mark-cancelled",
    MarkFailure => "mark-failure",
    MarkSkipped => "mark-skipped",
    MarkSuccess => "mark-success",
    Merge => "merge",
    Gavel => "gavel",
    Message => "message",
    Mic => "mic",
    MicOff => "mic-off",
    Minus => "minus",
    Moon => "moon",
    More => "more",
    Mouse => "mouse",
    Move => "move",
    Music => "music",
    Network => "network",
    Panel => "panel",
    PanelLeft => "panel-left",
    PanelRight => "panel-right",
    PanelBottom => "panel-bottom",
    Pencil => "pencil",
    Android => "android",
    Phone => "phone",
    Pinch => "pinch",
    Plug => "plug",
    Plus => "plus",
    Pin => "pin",
    PinOff => "pin-off",
    Pointer => "pointer",
    Pull => "pull",
    Power => "power",
    Coffee => "coffee",
    Presentation => "presentation",
    PullRequest => "pull-request",
    Push => "push",
    Puzzle => "puzzle",
    Record => "record",
    Refresh => "refresh",
    Reply => "reply",
    Releases => "releases",
    Rocket => "rocket",
    Replace => "replace",
    Resize => "resize",
    Minimize => "minimize",
    Restore => "restore",
    Resume => "resume",
    Rotate => "rotate",
    Rows2 => "rows-2",
    Run => "run",
    Rundeck => "rundeck",
    Search => "search",
    Server => "server",
    Cpu => "cpu",
    MemoryStick => "memory-stick",
    HardDrive => "hard-drive",
    Settings => "settings",
    Share => "share",
    Send => "send",
    Shield => "shield",
    ShieldBolt => "shield-bolt",
    ShieldCheck => "shield-check",
    Signoz => "signoz",
    Slack => "slack",
    Sort => "sort",
    Sparkle => "sparkle",
    SquareKanban => "square-kanban",
    SquarePlus => "square-plus",
    Swap => "swap",
    Stack => "stack",
    Star => "star",
    StarFill => "star-fill",
    Stash => "stash",
    Status => "status",
    Steps => "steps",
    Stop => "stop",
    Pause => "pause",
    Swipe => "swipe",
    Table => "table",
    Tablet => "tablet",
    Tag => "tag",
    Tabs => "tabs",
    Tap => "tap",
    Terminal => "terminal",
    Text => "text",
    ClipboardPaste => "clipboard-paste",
    TextSelect => "text-select",
    Timer => "timer",
    TouchPath => "touch-path",
    Trash => "trash",
    Eraser => "eraser",
    Undo => "undo",
    Unlink => "unlink",
    Upload => "upload",
    User => "user",
    Users => "users",
    Vercel => "vercel",
    PhoneQr => "phone-qr",
    Viewport => "viewport",
    Wand => "wand",
    Warning => "warning",
    InfoCircle => "info-circle",
    CheckCircle => "check-circle",
    AlertCircle => "alert-circle",
    Waterfall => "waterfall",
    Window => "window",
    Workflow => "workflow",
    Wrap => "wrap",
    Wrench => "wrench",
    Grok => "grok",
    Hermes => "hermes",
    Muse => "muse",
    Antigravity => "antigravity",
    Empryo => "empryo",
    Omp => "omp",
    OpenCode => "opencode",
    Pi => "pi",
    Alibaba => "bailian",
    Anthropic => "anthropic",
    Baseten => "baseten",
    Cerebras => "cerebras",
    DeepSeek => "deepseek",
    Fireworks => "fireworks",
    Gemini => "gemini",
    Groq => "groq",
    Hunyuan => "hunyuan",
    Kimi => "kimi",
    LmStudio => "lmstudio",
    Meta => "meta",
    MiniMax => "minimax",
    Mistral => "mistral",
    Moonshot => "moonshot",
    NousResearch => "nousresearch",
    Ollama => "ollama",
    OpenAi => "openai",
    OpenRouter => "openrouter",
    StepFun => "stepfun",
    Synthetic => "synthetic",
    Together => "together",
    Volcengine => "volcengine",
    XAi => "xai",
    Xiaomi => "xiaomimimo",
    Zhipu => "zhipu",
    Postgresql => "postgresql",
    Mysql => "mysql",
    Sqlite => "sqlite",
    Apple => "apple",
    Hetzner => "hetzner",
    DigitalOcean => "digitalocean",
    Nvidia => "nvidia",
    Ubuntu => "ubuntu",
    Debian => "debian",
    Omarchy => "omarchy",
    OnePassword => "onepassword",
    Linux => "linux",
    WindowMinimize => "window-minimize",
    WindowMaximize => "window-maximize",
    Maximize => "maximize",
    WindowRestore => "window-restore",
    WindowClose => "window-close",
    Notion => "notion",
    Sentry => "sentry",
    Tailscale => "tailscale",
    Atlassian => "atlassian",
    Stripe => "stripe",
    Supabase => "supabase",
    Posthog => "posthog",
    Datadog => "datadog",
    Intercom => "intercom",
    Neon => "neon",
    Netlify => "netlify",
    Railway => "railway",
    Prisma => "prisma",
    Workos => "workos",
    Todoist => "todoist",
    Huggingface => "huggingface",
    Context7 => "context7",
    Figma => "figma",
    Asana => "asana",
    Hubspot => "hubspot",
    Gmail => "gmail",
    GoogleDrive => "google_drive",
    GoogleCalendar => "google_calendar",
    Microsoft365 => "microsoft365",
    Paypal => "paypal",
    Webflow => "webflow",
    Canva => "canva",
);

impl Icon {
    /// The star of something starred, filled, or of something that can be, in outline.
    pub fn star(starred: bool) -> Self {
        if starred {
            Icon::StarFill
        } else {
            Icon::Star
        }
    }
}

/// Whether an SVG draws in `currentColor`.
#[expect(
    clippy::indexing_slicing,
    reason = "runs only at compile time, and the loop bounds keep both indexes in range"
)]
const fn tints(svg: &[u8]) -> bool {
    let needle = b"currentColor";
    let mut start = 0;
    while start + needle.len() <= svg.len() {
        let mut matched = 0;
        while matched < needle.len() && svg[start + matched] == needle[matched] {
            matched += 1;
        }
        if matched == needle.len() {
            return true;
        }
        start += 1;
    }
    false
}

/// The paths GPUI Kit's widgets draw their icons from, each one of the app's own: a toast's
/// mark for its kind, a submenu's and a select's chevron.
const KIT_ICONS: &[(&str, &[u8])] = &[
    ("icons/info.svg", include_bytes!("../assets/icons/info.svg")),
    (
        "icons/circle-check.svg",
        include_bytes!("../assets/icons/circle-check.svg"),
    ),
    (
        "icons/circle-x.svg",
        include_bytes!("../assets/icons/circle-x.svg"),
    ),
    (
        "icons/triangle-alert.svg",
        include_bytes!("../assets/icons/triangle-alert.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../assets/icons/chevron.svg"),
    ),
    (
        "icons/loader.svg",
        include_bytes!("../assets/icons/loader.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
];

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .chain(KIT_ICONS)
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .chain(KIT_ICONS)
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

enum SharpPicture {}

impl Asset for SharpPicture {
    type Source = (Icon, i32, bool);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (icon, side, dark): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let bytes = FILES
                .iter()
                .find(|(name, _)| *name == icon.path())
                .map_or(&[][..], |(_, bytes)| *bytes);
            let recolored;
            let bytes = if icon == Icon::Empryo && !dark {
                // Empryo ships separate dark and light Mote palettes for contrast on each ground.
                recolored = String::from_utf8_lossy(bytes)
                    .replace("#a6dcf0", "#31697e")
                    .replace("#eca3c4", "#a34170")
                    .into_bytes();
                recolored.as_slice()
            } else {
                bytes
            };
            let svg = renderer.parse_svg(bytes)?;
            let side = DevicePixels(side);
            Ok(renderer.render_parsed(&svg, SvgSize::ExactSize(size(side, side)))?)
        }
    }
}

/// A coloured icon rendered at the pixels it covers, since GPUI's `svg()` can only tint a shape
/// and its `img()` stretches one small bitmap to every size.
pub fn sharp_picture(icon: Icon, points: f32) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let side = (points * window.scale_factor()).ceil() as i32;
        let dark = icon != Icon::Empryo || crate::theme::Tokens::get(cx).dark;
        window
            .use_asset::<SharpPicture>(&(icon, side, dark), cx)
            .or_else(|| {
                let while_it_renders = Resource::Embedded(icon.path().into());
                window.use_asset::<ImgResourceLoader>(&while_it_renders, cx)
            })
    }))
}

enum DynamicConnectorIcon {}

impl Asset for DynamicConnectorIcon {
    type Source = (String, i32);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (path, side): Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let bytes = std::fs::read(&path)
                .map_err(|error| ImageCacheError::Asset(error.to_string().into()))?;
            if path.to_ascii_lowercase().ends_with(".svg") {
                let svg = renderer.parse_svg(&bytes)?;
                let side = DevicePixels(side);
                Ok(renderer.render_parsed(&svg, SvgSize::ExactSize(size(side, side)))?)
            } else {
                crate::picture::render_raster_at(&bytes, None, side.max(1) as u32, false)
                    .map_err(|error| ImageCacheError::Asset(error.into()))
            }
        }
    }
}

/// Renders a sanitized disk-cached Remote MCP connector icon (SVG or raster) at crisp device pixels.
pub fn dynamic_connector_picture(path: String, points: f32) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let side = (points * window.scale_factor()).ceil().max(1.) as i32;
        window.use_asset::<DynamicConnectorIcon>(&(path.clone(), side), cx)
    }))
}

pub fn agent(provider: &str) -> Icon {
    match provider {
        "codex" => Icon::Codex,
        "claude" => Icon::Claude,
        "grok" => Icon::Grok,
        "hermes" => Icon::Hermes,
        "muse" => Icon::Muse,
        "antigravity" => Icon::Antigravity,
        "empryo" => Icon::Empryo,
        "omp" => Icon::Omp,
        "opencode" => Icon::OpenCode,
        "pi" => Icon::Pi,
        "sikemux" => Icon::Logo,
        _ => Icon::Agent,
    }
}

/// The logo of who serves a model: a provider from `model-providers.json`, or an agent's maker
/// by name, such as "Anthropic". A provider the person added has none, so it takes the agent glyph.
pub fn model_provider(provider: &str) -> Icon {
    let provider = provider.to_ascii_lowercase();
    match provider.strip_suffix("-cn").unwrap_or(&provider) {
        "anthropic" => Icon::Anthropic,
        "openai" => Icon::OpenAi,
        "xai" => Icon::XAi,
        "google" | "gemini" => Icon::Gemini,
        "meta" => Icon::Meta,
        "nous research" => Icon::NousResearch,
        "zai" => Icon::Zhipu,
        "minimax" => Icon::MiniMax,
        "kimi-code" => Icon::Kimi,
        "moonshot" => Icon::Moonshot,
        "alibaba" | "alibaba-coding-plan" | "alibaba-token-plan" => Icon::Alibaba,
        "volcengine" | "volcengine-coding-plan" => Icon::Volcengine,
        "xiaomi" | "xiaomi-token-plan" | "xiaomi-token-plan-eu" => Icon::Xiaomi,
        "stepfun" | "stepfun-step-plan" => Icon::StepFun,
        "tencent-tokenhub" | "tencent-coding-plan" => Icon::Hunyuan,
        "opencode-go" => Icon::OpenCode,
        "synthetic" => Icon::Synthetic,
        "ollama" | "ollama-cloud" => Icon::Ollama,
        "openrouter" => Icon::OpenRouter,
        "baseten" => Icon::Baseten,
        "together" => Icon::Together,
        "fireworks" => Icon::Fireworks,
        "groq" => Icon::Groq,
        "cerebras" => Icon::Cerebras,
        "deepseek" => Icon::DeepSeek,
        "mistral" => Icon::Mistral,
        "vercel" => Icon::Vercel,
        "lmstudio" => Icon::LmStudio,
        _ => Icon::Agent,
    }
}

impl From<Icon> for gpui_kit::component::Icon {
    fn from(icon: Icon) -> Self {
        gpui_kit::component::Icon::default().path(icon.path())
    }
}
