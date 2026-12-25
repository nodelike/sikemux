//! Unified Voice settings: one surface shared by dictation and live calls across Mac and mobile.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::Disableable;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, ParentElement, SharedString, Styled, Window,
};
use sikemux_calls::call as rpc;
use sikemux_calls::voice::VoiceConfigSetParams;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::voice::{DictationProvider, VoiceConfigView, VoiceTone};

use crate::core::Target;
use crate::icons::Icon;
use crate::settings::index::Page::Voice;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows::{self, Choice};
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_4, TEXT_XS};
use crate::ui;
use crate::voice::Phase;
use crate::workbench::Workbench;

/// What a search finds on the Voice settings page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Voice,
        "Voice",
        "voice dictation live call speech audio microphone parakeet elevenlabs deepgram",
    ),
    row(
        Voice,
        "Voice",
        "Voice engine",
        "provider engine auto managed edge elevenlabs scribe deepgram nova parakeet local",
    ),
    row(
        Voice,
        "Voice",
        "Speaking voice",
        "tone calm bright warm preview tts audio",
    ),
    row(
        Voice,
        "Voice",
        "Talk to",
        "default agent chief live call target",
    ),
    row(
        Voice,
        "Voice",
        "Clean up dictation",
        "polish grammar cleanup dictionary terms names",
    ),
    row(
        Voice,
        "Voice",
        "Live captions",
        "captions subtitles transcript live call",
    ),
    row(
        Voice,
        "Voice",
        "Offline Mac fallback (Parakeet)",
        "parakeet offline local nvidia neural engine download speech model",
    ),
    section(
        Voice,
        "Shortcuts",
        "shortcut fn right option alt space hold to talk live call",
    ),
    row(
        Voice,
        "Shortcuts",
        "Dictate anywhere",
        "hold fn right option dictate paste anywhere",
    ),
    row(
        Voice,
        "Shortcuts",
        "Start a live call",
        "alt space option space live call shortcut",
    ),
    section(
        Voice,
        "Live calls",
        "save live calls chat history transcript sync",
    ),
    row(
        Voice,
        "Live calls",
        "Save calls to chat",
        "save live calls to chat thread history mobile sync",
    ),
];

const PROVIDERS: [DictationProvider; 5] = [
    DictationProvider::Auto,
    DictationProvider::ManagedEdge,
    DictationProvider::ElevenLabsScribe,
    DictationProvider::DeepgramNova3,
    DictationProvider::LocalParakeet,
];

const TONES: [VoiceTone; 3] = [VoiceTone::Calm, VoiceTone::Bright, VoiceTone::Warm];

fn provider_label(provider: DictationProvider) -> &'static str {
    match provider {
        DictationProvider::Auto => n!("Auto (best available)"),
        DictationProvider::ManagedEdge => n!("Managed Edge"),
        DictationProvider::ElevenLabsScribe => n!("ElevenLabs Scribe"),
        DictationProvider::DeepgramNova3 => n!("Deepgram Nova 3"),
        DictationProvider::LocalParakeet => n!("Local Parakeet"),
    }
}

fn tone_label(tone: VoiceTone) -> &'static str {
    match tone {
        VoiceTone::Calm => n!("Calm"),
        VoiceTone::Bright => n!("Bright"),
        VoiceTone::Warm => n!("Warm"),
    }
}

pub struct Fields {
    provider: Choice,
    tone: Choice,
    default_agent: Choice,
    /// Snapshot key so choices rebuild if the Core config arrives after open.
    synced: Option<(DictationProvider, VoiceTone, String)>,
}

fn agent_options(bench: &Workbench, current: Option<&str>) -> Vec<String> {
    let mut names = vec!["@Chief".to_owned()];
    if let Some(view) = bench.this_view() {
        for agent in view.inbox.agents.iter().chain(&view.inbox.kept) {
            if let Some(name) = agent.name.as_deref().filter(|s| !s.is_empty()) {
                let formatted = if name.starts_with('@') {
                    name.to_owned()
                } else {
                    format!("@{name}")
                };
                if !names.contains(&formatted) {
                    names.push(formatted);
                }
            }
        }
    }
    let normalized = normalize_agent(current);
    if !names.contains(&normalized) {
        names.push(normalized);
    }
    names
}

fn normalize_agent(name: Option<&str>) -> String {
    match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) if value.starts_with('@') => value.to_owned(),
        Some(value) => format!("@{value}"),
        None => "@Chief".to_owned(),
    }
}

fn config_or_default(bench: &Workbench) -> VoiceConfigView {
    bench.voice_config.clone().unwrap_or_default()
}

fn sync_key(cfg: &VoiceConfigView) -> (DictationProvider, VoiceTone, String) {
    (
        cfg.dictation_provider,
        cfg.speaking_voice,
        normalize_agent(cfg.default_agent.as_deref()),
    )
}

pub fn stale(fields: &Fields, bench: &Workbench) -> bool {
    bench
        .voice_config
        .as_ref()
        .is_some_and(|cfg| fields.synced.as_ref() != Some(&sync_key(cfg)))
}

pub fn make(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    bench.read_voice_config(cx);
    rebuild_choices(bench, window, cx);
}

pub fn rebuild_choices(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let cfg = config_or_default(bench);
    let provider_idx = PROVIDERS
        .iter()
        .position(|p| *p == cfg.dictation_provider)
        .unwrap_or(0);
    let provider = Choice::new(
        PROVIDERS
            .iter()
            .map(|p| crate::i18n::tr(provider_label(*p)))
            .collect(),
        provider_idx,
        |bench, at, cx| {
            if let Some(&picked) = PROVIDERS.get(at) {
                apply_config(
                    bench,
                    VoiceConfigSetParams {
                        dictation_provider: Some(picked),
                        ..Default::default()
                    },
                    cx,
                );
            }
        },
        window,
        cx,
    );
    let tone_idx = TONES
        .iter()
        .position(|t| *t == cfg.speaking_voice)
        .unwrap_or(0);
    let tone = Choice::new(
        TONES
            .iter()
            .map(|t| crate::i18n::tr(tone_label(*t)))
            .collect(),
        tone_idx,
        |bench, at, cx| {
            if let Some(&picked) = TONES.get(at) {
                apply_config(
                    bench,
                    VoiceConfigSetParams {
                        speaking_voice: Some(picked),
                        ..Default::default()
                    },
                    cx,
                );
            }
        },
        window,
        cx,
    );
    let agents = agent_options(bench, cfg.default_agent.as_deref());
    let current_agent = normalize_agent(cfg.default_agent.as_deref());
    let agent_idx = agents.iter().position(|a| a == &current_agent).unwrap_or(0);
    let agent_values = agents.clone();
    let default_agent = Choice::new(
        agents,
        agent_idx,
        move |bench, at, cx| {
            if let Some(picked) = agent_values.get(at) {
                apply_config(
                    bench,
                    VoiceConfigSetParams {
                        default_agent: Some(picked.clone()),
                        ..Default::default()
                    },
                    cx,
                );
            }
        },
        window,
        cx,
    );
    let synced = bench.voice_config.as_ref().map(sync_key);
    super::change_pages(bench, cx, |pages, _| {
        pages.voice = Some(Fields {
            provider,
            tone,
            default_agent,
            synced,
        });
    });
}

fn apply_config(bench: &mut Workbench, params: VoiceConfigSetParams, cx: &mut Context<Workbench>) {
    let mut next = config_or_default(bench);
    if let Some(provider) = params.dictation_provider {
        next.dictation_provider = provider;
    }
    if let Some(polish_enabled) = params.polish_enabled {
        next.polish_enabled = polish_enabled;
    }
    if let Some(speaking_voice) = params.speaking_voice {
        next.speaking_voice = speaking_voice;
    }
    if let Some(ref default_agent) = params.default_agent {
        next.default_agent = Some(default_agent.clone());
    }
    if let Some(live_captions) = params.live_captions {
        next.live_captions = live_captions;
    }
    if let Some(save_calls_to_chat) = params.save_calls_to_chat {
        next.save_calls_to_chat = save_calls_to_chat;
    }
    bench.voice_config = Some(next);
    bench.parts.redraw_stage(cx);

    let core = Target::here(&bench.asks);
    let this = cx.weak_entity();
    cx.spawn(async move |_, cx| {
        if let Ok(updated) = core.request_typed::<rpc::VoiceConfigSet>(params).await {
            let _ = this.update(cx, |bench, cx| {
                bench.voice_config = Some(updated);
                bench.parts.redraw_stage(cx);
            });
        }
    })
    .detach();
}

fn parakeet_row(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> gpui_kit::Div {
    let dictating = bench.preferences().voice_dictation;
    let (phase, downloading, reason) = {
        let voice = bench.voice.read(cx);
        (voice.phase(), voice.downloading(), voice.reason().cloned())
    };
    let detail: SharedString = match (dictating, phase, downloading, reason) {
        (_, Phase::Unsupported, _, reason) => {
            reason.unwrap_or_else(|| t!("Not available on this host.").into())
        }
        (_, _, _, Some(reason)) => reason,
        (false, _, _, _) => t!(
            "Runs locally on Apple Silicon when offline. Parakeet (~600 MB) downloads once when turned on."
        )
        .into(),
        (true, Phase::Preparing, Some(fraction), _) => {
            t!("Downloading Parakeet... {percent}%", percent = (fraction * 100.).round()).into()
        }
        (true, Phase::Preparing, None, _) => {
            t!("Preparing for the Neural Engine. First run takes about 30 seconds.").into()
        }
        (true, Phase::Off, _, _) => t!("Not loaded.").into(),
        (true, _, _, _) => t!("Ready on this Mac. Dictation falls back to Parakeet whenever offline.").into(),
    };
    rows::row_with(
        None,
        t!("Offline Mac fallback (Parakeet)"),
        Some(detail),
        rows::switch(
            "voice-parakeet-fallback",
            PreferenceChange::VoiceDictation,
            dictating,
            this,
        )
        .disabled(phase == Phase::Unsupported),
        cx,
    )
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(fields) = &pages.voice else {
        return Vec::new();
    };
    let cfg = config_or_default(bench);
    let t = Tokens::get(cx);
    let mac = cfg!(target_os = "macos");

    let preview_voice = {
        let this = this.clone();
        let tone = cfg.speaking_voice;
        ui::Button::new("voice-preview-tone", t!("Preview"), ui::Variant::Outline)
            .icon(Icon::Volume)
            .on_click(move |_, window, cx| {
                let label = crate::i18n::tr(tone_label(tone));
                this.update(cx, |_, cx| {
                    gpui_kit::component::WindowExt::push_notification(
                        window,
                        t!("Speaking voice set to {tone}.", tone = label),
                        cx,
                    );
                });
            })
    };

    let tone_control = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(fields.tone.view().w(px(132.)))
        .child(preview_voice);

    let polish_switch = {
        let this = this.clone();
        Switch::new("voice-polish")
            .checked(cfg.polish_enabled)
            .on_change(move |on: &bool, _: &mut Window, cx: &mut App| {
                let on = *on;
                this.update(cx, |bench, cx| {
                    apply_config(
                        bench,
                        VoiceConfigSetParams {
                            polish_enabled: Some(on),
                            ..Default::default()
                        },
                        cx,
                    );
                });
            })
    };

    let captions_switch = {
        let this = this.clone();
        Switch::new("voice-live-captions")
            .checked(cfg.live_captions)
            .on_change(move |on: &bool, _: &mut Window, cx: &mut App| {
                let on = *on;
                this.update(cx, |bench, cx| {
                    apply_config(
                        bench,
                        VoiceConfigSetParams {
                            live_captions: Some(on),
                            ..Default::default()
                        },
                        cx,
                    );
                });
            })
    };

    let save_calls_switch = {
        let this = this.clone();
        Switch::new("voice-save-calls")
            .checked(cfg.save_calls_to_chat)
            .on_change(move |on: &bool, _: &mut Window, cx: &mut App| {
                let on = *on;
                this.update(cx, |bench, cx| {
                    apply_config(
                        bench,
                        VoiceConfigSetParams {
                            save_calls_to_chat: Some(on),
                            ..Default::default()
                        },
                        cx,
                    );
                });
            })
    };

    let mut voice_body = div()
        .child(rows::row(
            t!("Voice engine"),
            Some(t!(
                "Automatically picks the clearest available engine and falls back offline."
            )),
            fields.provider.view(),
            cx,
        ))
        .child(rows::row(
            t!("Speaking voice"),
            Some(t!("Voice used when an agent talks back on a live call.")),
            tone_control,
            cx,
        ))
        .child(rows::row(
            t!("Talk to"),
            Some(t!(
                "Who answers when you start a live call outside a specific chat."
            )),
            fields.default_agent.view(),
            cx,
        ))
        .child(rows::row(
            t!("Clean up dictation"),
            Some(t!("Fixes grammar and your team's names before pasting.")),
            polish_switch,
            cx,
        ))
        .child(rows::row(
            t!("Live captions"),
            Some(t!("Show what you and the agent say during a call.")),
            captions_switch,
            cx,
        ));
    if mac {
        voice_body = voice_body.child(parakeet_row(bench, this, cx));
    }

    let shortcuts_body = div()
        .child(rows::row(
            t!("Dictate anywhere"),
            Some(t!("Works in Sikemux and any other app on this Mac.")),
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(ui::keycap("Hold Fn", cx))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(t!("or")),
                )
                .child(ui::keycap("Hold right ⌥", cx)),
            cx,
        ))
        .child(rows::row(
            t!("Start a live call"),
            Some(t!("Opens a live call with the agent in front or @Chief.")),
            ui::keycap("⌥ Space", cx),
            cx,
        ));

    let calls_body = div()
        .child(rows::row(
            t!("Save calls to chat"),
            Some(t!(
                "Turns spoken conversations into normal messages in the thread."
            )),
            save_calls_switch,
            cx,
        ))
        .child(
            div()
                .px(SPACE_4)
                .py(px(10.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("Same on iPhone and Android. Nothing to set up twice.")),
        );

    vec![
        rows::section(n!("Voice"), None, None, lit("Voice"), voice_body, cx),
        rows::section(
            n!("Shortcuts"),
            None,
            None,
            lit("Shortcuts"),
            shortcuts_body,
            cx,
        ),
        rows::section(
            n!("Live calls"),
            None,
            None,
            lit("Live calls"),
            calls_body,
            cx,
        ),
    ]
}
