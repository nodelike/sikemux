//! Plays a scene: its timing, the pointer and keys it sends, and what it records.

use super::*;

pub(super) enum Sink {
    Video {
        ffmpeg: Child,
        input: Option<ChildStdin>,
        partial: PathBuf,
        out: PathBuf,
    },
    Stills {
        frames: Vec<u64>,
    },
}

/// Where steps that last go, a little at a time each frame.
pub(super) enum Motion {
    Cursor {
        from: (f32, f32),
        control: (f32, f32),
        to: (f32, f32),
    },
    Camera {
        from: View,
        to: View,
    },
    Press {
        from: f32,
        to: f32,
    },
    Pinch {
        factor: f32,
    },
    Pan {
        dx: f32,
        dy: f32,
    },
    End,
}

pub(super) struct Tween {
    pub(super) id: u64,
    pub(super) start: f64,
    pub(super) duration: f64,
    pub(super) motion: Motion,
    pub(super) began: bool,
    pub(super) done: f64,
}

#[derive(Debug)]
pub(super) struct Finished;

/// The file a step names, beside its scene.
fn read_beside(
    (scenes, shared): &(PathBuf, Option<PathBuf>),
    step: &Step,
    at: usize,
) -> anyhow::Result<Vec<u8>> {
    let path = resolve_scene_path(scenes, shared.as_deref(), step.text(at)?);
    std::fs::read(&path).with_context(|| format!("line {}: {}", step.line, path.display()))
}

impl std::fmt::Display for Finished {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("every still is taken")
    }
}

impl std::error::Error for Finished {}

pub(super) struct Director {
    pub(super) cx: HeadlessAppContext,
    pub(super) window: AnyWindowHandle,
    pub(super) stage: (f32, f32),
    pub(super) origin: (f32, f32),
    pub(super) pictures_a_frame: usize,
    pub(super) ticks: u64,
    pub(super) waited_ms: f64,
    pub(super) clock: PathBuf,
    pub(super) recording: bool,
    pub(super) recorded: u64,
    pub(super) pointer: Pointer,
    pub(super) held: bool,
    pub(super) sent: Option<(f32, f32)>,
    pub(super) forced: Option<Shape>,
    pub(super) view: View,
    pub(super) end: f32,
    pub(super) tweens: Vec<Tween>,
    pub(super) next_id: u64,
    pub(super) lens: Option<u64>,
    pub(super) bench: Option<gpui::Entity<workbench::Workbench>>,
    #[cfg(target_os = "macos")]
    pub(super) stand_in: Option<native::StandIn>,
    /// Who the rail shows as signed in, kept over whatever the core says.
    pub(super) signed_in: Option<sikemux_view::device::AccountInfo>,
    /// How updating stands, as Settings → About shows it, kept over whatever the core says.
    pub(super) update: Option<sikemux_view::updates::UpdateStatus>,
    /// The least version the accounts server is said to take, kept over whatever the core says.
    pub(super) least: Option<String>,
    /// Calls the scene put to the person that no agent asked, kept in this host's view over
    /// whatever the core says.
    pub(super) calls: Vec<sikemux_view::calls::PersonCall>,
    pub(super) servers: Vec<sikemux_view::device::ServerAccountView>,
    pub(super) team_server: String,
    /// The pictures of the scene's orgs, by the name each org's logo goes by.
    pub(super) logos: Vec<(String, Vec<u8>)>,
    /// The projects a scene shares with one of its orgs, each by its id and the org's.
    pub(super) shares: Vec<(String, String)>,
    /// The projects a scene has in one of its orgs' catalogs, each by its id and the org's.
    pub(super) published: Vec<(String, String)>,
    /// The accounts and plan limits a scene shows over whatever the core says.
    #[cfg(feature = "drive")]
    pub(super) limits: Option<sikemux_gpui::drive::StagedAccounts>,
    /// The folders a step's files are looked for in: the scene's own, then the shared one.
    pub(super) scenes: (PathBuf, Option<PathBuf>),
    pub(super) compositor: Compositor,
    pub(super) output: (u32, u32),
    pub(super) sink: Sink,
    pub(super) still: Option<PathBuf>,
    pub(super) snap: Option<PathBuf>,
    pub(super) stills: PathBuf,
    pub(super) grid: bool,
    pub(super) events: Vec<Value>,
    pub(super) seed: u32,
    pub(super) moments: u64,
    pub(super) began: Instant,
    /// Time spent drawing the app, reading its pictures back, framing them and encoding, for
    /// the progress line.
    pub(super) spent: [Duration; 4],
}

pub(super) fn hand_ease(p: f64) -> f64 {
    p * p * p * (10. + p * (6. * p - 15.))
}

pub(super) fn out_ease(p: f64) -> f64 {
    1. - (1. - p).powi(3)
}

pub(super) fn in_out(p: f64) -> f64 {
    if p < 0.5 {
        4. * p * p * p
    } else {
        1. - (-2. * p + 2.).powi(3) / 2.
    }
}

/// The camera's curve, CSS's cubic-bezier(0.2, 0.8, 0.2, 1): it starts fast and settles gently.
pub(super) fn lens_ease(p: f64) -> f64 {
    let along = |t: f64, a: f64, b: f64| {
        3. * a * t * (1. - t).powi(2) + 3. * b * t * t * (1. - t) + t.powi(3)
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..30 {
        let mid = (low + high) / 2.;
        if along(mid, 0.2, 0.2) < p {
            low = mid;
        } else {
            high = mid;
        }
    }
    along((low + high) / 2., 0.8, 1.)
}

/// One frame of a composer: what its empty draft says, and how its trust mode and model look.
struct Frame {
    at: f64,
    origin: gpui::Point<gpui::ScaledPixels>,
    says: String,
    look: image::RgbaImage,
}

impl Director {
    pub(super) fn now(&self) -> f64 {
        self.ticks as f64 / (FPS * self.pictures_a_frame as f64)
    }

    pub(super) fn random(&mut self) -> f64 {
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.seed as f64 / u32::MAX as f64
    }

    pub(super) fn mark(&mut self, kind: &str, detail: Option<Value>) {
        if !self.recording {
            return;
        }
        let at = (self.recorded as f64 / FPS * 1000.).round() / 1000.;
        let mut event = json!({ "kind": kind, "at": at });
        if let (Some(detail), Some(fields)) = (detail, event.as_object_mut()) {
            fields.insert("detail".to_owned(), detail);
        }
        self.events.push(event);
    }

    pub(super) fn tween(&mut self, duration: f64, motion: Motion) -> u64 {
        self.next_id += 1;
        let step = 1. / (FPS * self.pictures_a_frame as f64);
        self.tweens.push(Tween {
            id: self.next_id,
            start: self.now(),
            duration: duration.max(step),
            motion,
            began: false,
            done: 0.,
        });
        self.next_id
    }

    pub(super) fn until(&mut self, id: u64) -> anyhow::Result<()> {
        while self.tweens.iter().any(|tween| tween.id == id) {
            self.frame()?;
        }
        Ok(())
    }

    pub(super) fn wait(&mut self, seconds: f64) -> anyhow::Result<()> {
        for _ in 0..(seconds * FPS).round() as u64 {
            self.frame()?;
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, event: PlatformInput) -> anyhow::Result<()> {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .map_err(|error| anyhow!("{error}"))
    }

    pub(super) fn position(&self) -> gpui::Point<gpui::Pixels> {
        point(px(self.pointer.x), px(self.pointer.y))
    }

    pub(super) fn write_clock(&self) {
        let ms = self.waited_ms + self.now() * 1000.;
        let fresh = self.clock.with_extension("next");
        if std::fs::write(&fresh, format!("{ms:.1}")).is_ok() {
            let _ = std::fs::rename(&fresh, &self.clock);
        }
    }

    /// Shows the world's account as signed in, with the core's orgs, over the core's view as each one arrives.
    pub(super) fn sign_in(&mut self) {
        let (Some(mut account), Some(bench)) = (self.signed_in.clone(), self.bench.clone()) else {
            return;
        };
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                if let Some(view) = bench.feeds.this.view.as_mut() {
                    if let Some(core) = view.account.as_deref() {
                        account.orgs.clone_from(&core.orgs);
                    }
                    if view.account.as_deref() != Some(&account) {
                        std::sync::Arc::make_mut(view).account = Some(Box::new(account));
                        bench.redraw_all(cx);
                    }
                }
            })
        });
    }

    /// Shows the scene's update status over the core's, whose throwaway build never updates.
    fn seed_update(&mut self) {
        let (Some(update), Some(bench)) = (self.update.clone(), self.bench.clone()) else {
            return;
        };
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                if bench.reads.update.as_ref() != Some(&update) {
                    bench.reads.update = Some(update);
                    cx.notify();
                }
            })
        });
    }

    /// Shows this build as one the accounts server no longer takes.
    fn seed_least(&mut self) {
        let (Some(minimum), Some(bench)) = (self.least.clone(), self.bench.clone()) else {
            return;
        };
        let required = Some(sikemux_wire::protocol::UpdateRequired {
            current: env!("CARGO_PKG_VERSION").into(),
            minimum,
        });
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                let stale = (bench.remote.as_mut()).filter(|told| told.update_required != required);
                if let Some(told) = stale {
                    told.update_required = required;
                    bench.redraw_all(cx);
                }
            })
        });
    }

    #[cfg(feature = "drive")]
    fn seed_limits(&mut self) {
        let (Some(bench), Some(staged)) = (&self.bench, &self.limits) else {
            return;
        };
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                sikemux_gpui::drive::stage_accounts(bench, staged, cx)
            })
        });
    }

    /// Keeps this Mac's own load and alerts out of the picture.
    fn seed_calm(&mut self) {
        let Some(bench) = self.bench.clone() else {
            return;
        };
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                let Some(view) = bench.feeds.this.view.as_mut() else {
                    return;
                };
                let busy = view.load.as_ref().is_some_and(|load| load.overloaded);
                if busy || !view.alerts.is_empty() {
                    let view = std::sync::Arc::make_mut(view);
                    if let Some(load) = view.load.as_mut() {
                        load.overloaded = false;
                    }
                    view.alerts.clear();
                    bench.redraw_all(cx);
                }
            });
        });
    }

    /// Shows the scene's servers over the core's, which knows none but the film's own, with
    /// their orgs on the person's account and on the projects of a space linked to one.
    fn seed_servers(&mut self) {
        let Some(bench) = self.bench.clone().filter(|_| !self.servers.is_empty()) else {
            return;
        };
        let servers = &self.servers;
        let shares = &self.shares;
        let published = &self.published;
        #[cfg(feature = "drive")]
        let logos = &self.logos;
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                let on_account =
                    |org: &sikemux_view::device::ServerOrgView| sikemux_view::device::AccountOrg {
                        id: org.id.clone(),
                        name: org.name.clone(),
                        role: org.role,
                        active: org.active,
                        preview: org.preview,
                        hidden: org.hidden,
                        logo: org.logo.clone(),
                    };
                // Held before the servers show, so the window never asks the core for them.
                #[cfg(feature = "drive")]
                {
                    let all: Vec<_> = (servers.iter().flat_map(|server| &server.orgs))
                        .map(on_account)
                        .collect();
                    let held = cx.default_global::<sikemux_gpui::drive::OrgLogos>();
                    held.follow_with_links(&all, &[]);
                    let mut staged = false;
                    for (logo, png) in logos {
                        staged |= held.stage(logo, png);
                    }
                    if staged {
                        bench.redraw_all(cx);
                    }
                }
                bench.take_servers(servers.clone(), cx);
                let Some(view) = bench.feeds.this.view.as_mut() else {
                    return;
                };
                let view = std::sync::Arc::make_mut(view);
                let orgs = || servers.iter().flat_map(|server| &server.orgs);
                let mut moved = false;
                if let Some(account) = view.account.as_deref_mut() {
                    let theirs = (servers.iter().filter(|server| server.primary))
                        .flat_map(|server| &server.orgs)
                        .map(on_account)
                        .collect();
                    moved = account.orgs != theirs;
                    account.orgs = theirs;
                }
                for (id, org) in published {
                    let project = (view.workspace.projects.iter_mut())
                        .find(|project| project.id == *id && project.org_project.is_none());
                    if let Some(project) = project {
                        project.org_project = serde_json::from_value(serde_json::json!({
                            "orgId": org, "orgProjectId": id, "slug": id,
                            "role": "contributor", "canWrite": true,
                        }))
                        .ok();
                        moved = true;
                    }
                }
                for (id, org) in shares {
                    let project = (view.workspace.projects.iter_mut())
                        .find(|project| project.id == *id && project.shared.is_none());
                    if let Some(project) = project {
                        project.shared = Some(sikemux_view::teammates::SharedOrg {
                            org: org.clone(),
                            name: String::new(),
                            logo: None,
                            paused: false,
                        });
                    }
                }
                for shared in (view.workspace.projects.iter_mut())
                    .filter_map(|project| project.shared.as_mut())
                    .filter(|shared| shared.name.is_empty())
                {
                    if let Some(org) = orgs().find(|org| org.id == shared.org) {
                        shared.name.clone_from(&org.name);
                        moved = true;
                    }
                }
                if moved {
                    bench.redraw_all(cx);
                }
            })
        });
    }

    /// Puts the scene's calls in this host's view, each asked by the agent of its asker's name,
    /// in the project of its project's name. One under the title of a call the core holds lends it
    /// what it would send, which only a signed-in connector can raise for real, and its evidence.
    pub(super) fn seed_calls(&mut self) {
        let Some(bench) = self.bench.clone().filter(|_| !self.calls.is_empty()) else {
            return;
        };
        let calls = self.calls.clone();
        self.cx.update(|cx| {
            bench.update(cx, |bench, cx| {
                let Some(view) = bench.feeds.this.view.as_mut() else {
                    return;
                };
                let mut new_calls = Vec::new();
                for call in &calls {
                    let held = (view.calls.iter()).position(|shown| {
                        shown.id == call.id || (shown.title.is_some() && shown.title == call.title)
                    });
                    if let Some(at) = held {
                        let lends = |shown: &sikemux_view::calls::PersonCall| {
                            shown.approval_preview != call.approval_preview
                                || shown.evidence != call.evidence
                        };
                        if view.calls.get(at).is_some_and(lends) {
                            let calls = &mut std::sync::Arc::make_mut(view).calls;
                            if let Some(shown) = calls.get_mut(at) {
                                shown.approval_preview.clone_from(&call.approval_preview);
                                shown.evidence.clone_from(&call.evidence);
                                bench.calls.update(cx, |_, cx| cx.notify());
                                cx.notify();
                            }
                        }
                        continue;
                    }
                    let mut call = call.clone();
                    let asker = (view.inbox.agents.iter())
                        .find(|agent| agent.name.as_deref() == Some(call.asker.name.as_str()));
                    let Some(asker) = asker else {
                        continue;
                    };
                    call.asker.agent_id = asker.agent_id.clone();
                    if let Some(project) = (view.workspace.projects.iter())
                        .find(|project| project.name == call.project)
                    {
                        call.project = project.path.to_string_lossy().into_owned();
                    }
                    new_calls.push(call);
                }
                if !new_calls.is_empty() {
                    std::sync::Arc::make_mut(view).calls.extend(new_calls);
                    cx.notify();
                }
            })
        });
    }

    pub(super) fn apply(&mut self) -> anyhow::Result<()> {
        let now = self.now();
        let mut events = Vec::new();
        let position = self.position();
        let mut finished = Vec::new();
        for tween in &mut self.tweens {
            let p = ((now - tween.start) / tween.duration).clamp(0., 1.);
            let phase = if !tween.began {
                TouchPhase::Started
            } else if p >= 1. {
                TouchPhase::Ended
            } else {
                TouchPhase::Moved
            };
            match &tween.motion {
                Motion::Cursor { from, control, to } => {
                    let e = hand_ease(p) as f32;
                    self.pointer.x =
                        (1. - e).powi(2) * from.0 + 2. * (1. - e) * e * control.0 + e * e * to.0;
                    self.pointer.y =
                        (1. - e).powi(2) * from.1 + 2. * (1. - e) * e * control.1 + e * e * to.1;
                }
                Motion::Camera { from, to } => {
                    let e = lens_ease(p) as f32;
                    let width = from.width * (to.width / from.width).powf(e);
                    let along = if (to.width - from.width).abs() > 1. {
                        (from.width - width) / (from.width - to.width)
                    } else {
                        e
                    };
                    self.view = View {
                        x: from.x + (to.x - from.x) * along,
                        y: from.y + (to.y - from.y) * along,
                        width,
                    };
                }
                Motion::Press { from, to } => {
                    self.pointer.press = from + (to - from) * out_ease(p) as f32;
                }
                Motion::Pinch { factor } => {
                    let e = in_out(p);
                    let by = factor.powf((e - tween.done) as f32);
                    tween.done = e;
                    events.push(PlatformInput::Pinch(PinchEvent {
                        position,
                        delta: by - 1.,
                        modifiers: Modifiers::default(),
                        phase,
                    }));
                }
                Motion::Pan { dx, dy } => {
                    let e = in_out(p);
                    let part = (e - tween.done) as f32;
                    tween.done = e;
                    events.push(PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(dx * part), px(dy * part))),
                        modifiers: Modifiers::default(),
                        touch_phase: phase,
                        source: ScrollSource::Pointer,
                    }));
                }
                Motion::End => {
                    self.end = p as f32;
                    self.pointer.opacity = (1. - p as f32 * 2.5).max(0.);
                }
            }
            tween.began = true;
            if p >= 1. {
                finished.push(tween.id);
            }
        }
        self.tweens.retain(|tween| !finished.contains(&tween.id));
        if self.lens.is_some_and(|lens| finished.contains(&lens)) {
            self.lens = None;
        }
        self.send_pointer()?;
        for event in events {
            self.dispatch(event)?;
        }
        Ok(())
    }

    pub(super) fn send_pointer(&mut self) -> anyhow::Result<()> {
        let now = (self.pointer.x, self.pointer.y);
        if self
            .sent
            .is_some_and(|sent| (sent.0 - now.0).abs() < 0.25 && (sent.1 - now.1).abs() < 0.25)
        {
            return Ok(());
        }
        self.sent = Some(now);
        let held = self.held.then_some(MouseButton::Left);
        self.dispatch(PlatformInput::MouseMove(MouseMoveEvent {
            position: self.position(),
            pressed_button: held,
            modifiers: Modifiers::default(),
        }))?;
        if self.forced.is_none() {
            let at = self.position();
            self.pointer.shape = self
                .cx
                .update_window(self.window, |_, window, _| {
                    gpui_base::test_support::snapshots(window)
                        .iter()
                        .filter(|element| element.visible() && element.bounds().contains(&at))
                        .filter_map(|element| {
                            let shape = match element.role()? {
                                Role::Button
                                | Role::Link
                                | Role::Tab
                                | Role::MenuItem
                                | Role::CheckBox
                                | Role::RadioButton
                                | Role::Switch
                                | Role::TreeItem
                                | Role::ListBoxOption => Shape::Hand,
                                Role::TextInput | Role::MultilineTextInput | Role::SearchInput => {
                                    Shape::Beam
                                }
                                _ => return None,
                            };
                            let size = element.bounds().size;
                            Some((f32::from(size.width) * f32::from(size.height), shape))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map_or(Shape::Arrow, |(_, shape)| shape)
                })
                .map_err(|error| anyhow!("{error}"))?;
        }
        Ok(())
    }

    pub(super) fn pump(&mut self) -> anyhow::Result<()> {
        #[cfg(target_os = "macos")]
        native::run_loop()?;
        self.cx.update(|cx| cx.set_reduce_motion(false));
        self.cx.run_until_parked();
        Ok(())
    }

    /// Saves the window as a display with one pixel to a point shows it, at the same instant.
    fn snap_at_1x(&mut self, path: &Path) -> anyhow::Result<()> {
        let (shot, density) = self
            .cx
            .update_window(self.window, |_, window, cx| {
                let density = window.scale_factor();
                window.set_scale_factor(1.);
                window.draw(cx).clear(cx);
                let shot = window.render_to_image();
                window.set_scale_factor(density);
                window.draw(cx).clear(cx);
                (shot, density)
            })
            .map_err(|error| anyhow!("{error}"))?;
        let shot = shot?;
        // The picture keeps the window's usual size, so the smaller drawing is in its corner.
        let side = |pixels: u32| (pixels as f32 / density).round() as u32;
        image::imageops::crop_imm(&shot, 0, 0, side(shot.width()), side(shot.height()))
            .to_image()
            .save(path)?;
        println!("film: saved {}", path.display());
        Ok(())
    }

    pub(super) fn frame(&mut self) -> anyhow::Result<()> {
        let wanted = self.snap.is_some()
            || self.recording
                && (self.still.is_some()
                    || match &self.sink {
                        Sink::Video { .. } => true,
                        Sink::Stills { frames } => frames.contains(&self.recorded),
                    });
        let step = Duration::from_secs_f64(1. / (FPS * self.pictures_a_frame as f64));
        for _ in 0..self.pictures_a_frame {
            let drawing = Instant::now();
            self.ticks += 1;
            self.write_clock();
            self.sign_in();
            self.seed_update();
            self.seed_least();
            self.seed_calls();
            self.seed_servers();
            self.seed_calm();
            #[cfg(feature = "drive")]
            self.seed_limits();
            self.apply()?;
            self.cx.advance_clock(step);
            self.pump()?;
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.simulate_next_frame(cx);
                })
                .map_err(|error| anyhow!("{error}"))?;
            self.pump()?;
            // Again, since what the core says in between puts its own back.
            self.seed_servers();
            self.seed_calm();
            self.cx
                .update_window(self.window, |_, window, cx| window.draw(cx).clear(cx))
                .map_err(|error| anyhow!("{error}"))?;
            self.spent[0] += drawing.elapsed();
            if wanted {
                let reading = Instant::now();
                let shot = self.cx.capture_screenshot(self.window)?;
                self.spent[1] += reading.elapsed();
                if let Some(path) = self.snap.take() {
                    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
                    let mut shot = shot.clone();
                    #[cfg(target_os = "macos")]
                    if let Some(stand_in) = &self.stand_in {
                        let above = self
                            .cx
                            .update_window(self.window, |_, window, _| {
                                window.painted_over_native_views().0
                            })
                            .map_err(|error| anyhow!("{error}"))?;
                        stand_in.lay_over(&mut shot, &above)?;
                    }
                    shot.save(&path)?;
                    println!("film: saved {}", path.display());
                }
                let framing = Instant::now();
                self.compositor.add(Picture {
                    window: &shot,
                    view: self.view,
                    pointer: Some(self.pointer),
                    end: self.end,
                    grid: self.grid,
                });
                self.spent[2] += framing.elapsed();
            }
        }
        if !self.recording {
            return Ok(());
        }
        if wanted {
            let (width, height) = self.output;
            let frame = self.compositor.take().to_vec();
            let still = self.still.take().or_else(|| match &self.sink {
                Sink::Stills { frames } if frames.contains(&self.recorded) => Some(
                    self.stills
                        .join(format!("still-{:.2}.png", self.recorded as f64 / FPS)),
                ),
                _ => None,
            });
            if let Some(path) = still {
                image::RgbaImage::from_raw(width, height, frame.clone())
                    .ok_or_else(|| anyhow!("frame size"))?
                    .save(&path)?;
                println!("film: saved {}", path.display());
            }
            if let Sink::Video {
                input: Some(input), ..
            } = &mut self.sink
            {
                let encoding = Instant::now();
                input.write_all(&frame)?;
                self.spent[3] += encoding.elapsed();
            }
        }
        self.recorded += 1;
        if self.recorded.is_multiple_of(60) {
            let each = |spent: Duration| spent.as_secs_f64() * 1000. / self.recorded as f64;
            println!(
                "film: {:.1} s filmed, {:.0} ms a frame: app {:.0}, reading {:.0}, framing {:.0}, encoding {:.0}",
                self.recorded as f64 / FPS,
                each(self.began.elapsed()),
                each(self.spent[0]),
                each(self.spent[1]),
                each(self.spent[2]),
                each(self.spent[3]),
            );
        }
        if let Sink::Stills { frames } = &self.sink {
            if frames.iter().all(|frame| *frame < self.recorded) {
                return Err(Finished.into());
            }
        }
        Ok(())
    }
}

/// A box on screen: left, top, width and height.
pub(super) type Rect = (f32, f32, f32, f32);

impl Director {
    pub(super) fn place(
        &mut self,
        step: &Step,
        at: usize,
    ) -> anyhow::Result<((f32, f32), Option<Rect>)> {
        let word = step
            .words
            .get(at)
            .ok_or_else(|| anyhow!("line {}: {} needs a place", step.line, step.verb))?
            .clone();
        if word.quoted {
            let label = word.text.clone();
            let found = self
                .cx
                .update_window(self.window, |_, window, _| {
                    gpui_base::test_support::snapshots(window)
                        .iter()
                        .filter(|element| {
                            element.visible() && element.label() == Some(label.as_str())
                        })
                        .map(|element| element.bounds())
                        .min_by(|a, b| {
                            (f32::from(a.size.width) * f32::from(a.size.height))
                                .total_cmp(&(f32::from(b.size.width) * f32::from(b.size.height)))
                        })
                })
                .map_err(|error| anyhow!("{error}"))?
                .ok_or_else(|| {
                    anyhow!(
                        "line {}: nothing labelled {:?} is shown",
                        step.line,
                        word.text
                    )
                })?;
            let rect = (
                f32::from(found.origin.x),
                f32::from(found.origin.y),
                f32::from(found.size.width),
                f32::from(found.size.height),
            );
            return Ok(((rect.0 + rect.2 / 2., rect.1 + rect.3 / 2.), Some(rect)));
        }
        match step.numbers(at).as_deref() {
            Some([x, y]) => Ok(((*x, *y), None)),
            Some([x, y, w, h]) => Ok(((x + w / 2., y + h / 2.), Some((*x, *y, *w, *h)))),
            _ => bail!("line {}: {:?} is not a place", step.line, word.text),
        }
    }

    pub(super) fn glide(
        &mut self,
        to: (f32, f32),
        duration: Option<f64>,
        background: bool,
    ) -> anyhow::Result<()> {
        let from = (self.pointer.x, self.pointer.y);
        let distance = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
        if distance < 1. {
            return Ok(());
        }
        let duration =
            duration.unwrap_or((280. + 210. * (1. + distance as f64 / 70.).log2()) / 1000.);
        let bend = if self.random() < 0.5 { -1. } else { 1. } * (distance * 0.08).min(60.);
        let control = (
            (from.0 + to.0) / 2. + (to.1 - from.1) / distance * bend,
            (from.1 + to.1) / 2. - (to.0 - from.0) / distance * bend,
        );
        let id = self.tween(duration, Motion::Cursor { from, control, to });
        if !background {
            self.until(id)?;
        }
        Ok(())
    }

    pub(super) fn press_to(&mut self, to: f32, duration: f64) -> anyhow::Result<()> {
        let from = self.pointer.press;
        let id = self.tween(duration, Motion::Press { from, to });
        self.until(id)
    }

    pub(super) fn button(
        &mut self,
        down: bool,
        button: MouseButton,
        count: usize,
    ) -> anyhow::Result<()> {
        let position = self.position();
        let modifiers = Modifiers::default();
        self.dispatch(if down {
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: count,
                first_mouse: false,
            })
        } else {
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: count,
            })
        })
    }

    pub(super) fn click(&mut self, button: MouseButton, count: usize) -> anyhow::Result<()> {
        self.mark("click", None);
        self.press_to(1., 0.07)?;
        for at in 1..=count {
            self.button(true, button, at)?;
            self.wait(0.08)?;
            self.button(false, button, at)?;
            if at < count {
                self.wait(0.05)?;
            }
        }
        self.press_to(0., 0.13)?;
        self.wait(0.16)
    }

    pub(super) fn zoom(&mut self, to: View, duration: f64, background: bool) -> anyhow::Result<()> {
        let change = self.view.width / to.width;
        if change > 1.15 {
            self.mark(
                "zoom-in",
                Some(json!({ "by": (change * 100.).round() / 100. })),
            );
        } else if change < 1. / 1.15 {
            self.mark(
                "zoom-out",
                Some(json!({ "by": (100. / change).round() / 100. })),
            );
        }
        if let Some(lens) = self.lens.take() {
            self.tweens.retain(|tween| tween.id != lens);
        }
        let id = self.tween(
            duration,
            Motion::Camera {
                from: self.view,
                to,
            },
        );
        self.lens = Some(id);
        if !background {
            self.until(id)?;
        }
        Ok(())
    }

    /// The camera framing `centre` (window points) `scale` times closer, kept inside the stage.
    pub(super) fn view_at(&self, centre: (f32, f32), scale: f32) -> View {
        let (sw, sh) = self.stage;
        let width = sw / scale.clamp(1., 5.);
        let height = width * sh / sw;
        let (cx, cy) = (self.origin.0 + centre.0, self.origin.1 + centre.1);
        View {
            x: (cx - width / 2.).clamp(0., sw - width),
            y: (cy - height / 2.).clamp(0., sh - height),
            width,
        }
    }

    pub(super) fn type_text(&mut self, text: &str, per_second: f64) -> anyhow::Result<()> {
        for letter in text.chars() {
            self.mark("key", None);
            let keystroke = match letter {
                ' ' => Keystroke {
                    modifiers: Modifiers::default(),
                    key: "space".into(),
                    key_char: Some(" ".into()),
                },
                _ => Keystroke {
                    modifiers: Modifiers {
                        shift: letter.is_uppercase(),
                        ..Modifiers::default()
                    },
                    key: letter.to_lowercase().to_string(),
                    key_char: Some(letter.to_string()),
                },
            };
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                })
                .map_err(|error| anyhow!("{error}"))?;
            let gap = (0.55 + self.random() * 0.9) / per_second;
            self.wait(if letter == ' ' { gap * 1.3 } else { gap })?;
        }
        Ok(())
    }

    /// Lets the core and the window catch up for `seconds` of real time, unfilmed.
    pub(super) fn settle(&mut self, seconds: f64) -> anyhow::Result<()> {
        let started = Instant::now();
        let step = Duration::from_millis(50);
        while started.elapsed() < Duration::from_secs_f64(seconds) {
            self.pump()?;
            std::thread::sleep(step);
            self.waited_ms += 50.;
            self.write_clock();
            self.cx.advance_clock(step);
            self.seed_calm();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.simulate_next_frame(cx);
                    window.draw(cx).clear(cx);
                })
                .map_err(|error| anyhow!("{error}"))?;
        }
        Ok(())
    }

    /// Where the composer's trust mode and model are drawn, and what its empty draft says.
    fn composer(&mut self) -> anyhow::Result<Option<(Bounds<gpui::ScaledPixels>, String)>> {
        self.cx
            .update_window(self.window, |_, window, _| {
                let drawn = gpui_base::test_support::snapshots(window);
                let of = |id: &str| {
                    (drawn.iter())
                        .find(|element| {
                            element.visible()
                                && element.path().last()
                                    == Some(&ElementId::from(SharedString::from(id.to_owned())))
                        })
                        .map(|element| element.bounds())
                };
                let says = (drawn.iter())
                    .filter(|element| element.visible())
                    .filter(|element| element.role() == Some(gpui::Role::MultilineTextInput))
                    .find_map(|element| element.label())?
                    .to_owned();
                let bar = of("picker-model")?;
                let bar = of("composer-yolo").map_or(bar, |mode| mode.union(&bar));
                Some((bar.scale(window.scale_factor()), says))
            })
            .map_err(|error| anyhow!("{error}"))
    }

    fn opens(&mut self, name: &str, key: &str, seconds: f64) -> anyhow::Result<()> {
        anyhow::ensure!(self.composer()?.is_none(), "a composer is already drawn");
        let pressed = Instant::now();
        self.cx
            .update_window(self.window, |_, window, cx| -> anyhow::Result<()> {
                let key = Keystroke::parse_with_os(key, cx.platform_info().os)?;
                window.dispatch_keystroke(key, cx);
                Ok(())
            })
            .map_err(|error| anyhow!("{error}"))??;
        let mut frames = Vec::<Frame>::new();
        while pressed.elapsed().as_secs_f64() < seconds {
            let frame = Instant::now();
            self.cx.advance_clock(Duration::from_secs_f64(1. / FPS));
            self.pump()?;
            self.cx
                .update_window(self.window, |_, window, cx| window.draw(cx).clear(cx))
                .map_err(|error| anyhow!("{error}"))?;
            let at = pressed.elapsed().as_secs_f64() * 1000.;
            if let Some((bar, says)) = self.composer()? {
                let shot = self.cx.capture_screenshot(self.window)?;
                let part = |pixels: gpui::ScaledPixels| pixels.0.round() as u32;
                let look = image::imageops::crop_imm(
                    &shot,
                    part(bar.origin.x),
                    part(bar.origin.y),
                    part(bar.size.width),
                    part(bar.size.height),
                )
                .to_image();
                if frames
                    .last()
                    .is_none_or(|last| last.says != says || last.look != look)
                {
                    shot.save(self.stills.join(format!("{name}-{at:.0}.png")))?;
                }
                frames.push(Frame {
                    at,
                    origin: bar.origin,
                    says,
                    look,
                });
            }
            std::thread::sleep(Duration::from_secs_f64(1. / FPS).saturating_sub(frame.elapsed()));
        }
        let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
            return Err(anyhow!("no composer was drawn"));
        };
        println!("film: {name} drawn at {:.0} ms: {}", first.at, first.says);
        // A new pane slides in, so what its bar looks like is compared once it has stopped.
        let mut looks = Vec::<&Frame>::new();
        for frame in frames.iter().filter(|frame| frame.origin == last.origin) {
            if looks
                .last()
                .is_none_or(|look| look.says != frame.says || look.look != frame.look)
            {
                looks.push(frame);
            }
        }
        for look in &looks {
            println!("film: {name} at {:.0} ms: {}", look.at, look.says);
        }
        anyhow::ensure!(
            frames.iter().all(|frame| frame.says == first.says),
            "the placeholder changed"
        );
        anyhow::ensure!(
            looks.len() == 1,
            "the composer was drawn {} ways",
            looks.len()
        );
        Ok(())
    }

    pub(super) fn moment(&mut self, agent_id: String, show: bool) -> anyhow::Result<()> {
        self.moments += 1;
        let moment = sikemux_view::inbox::Celebration {
            agent_id,
            at: sikemux_process::clock::epoch_ms(),
            count: self.moments,
            show,
        };
        self.cx
            .update_window(self.window, |_, _, cx| {
                sikemux_gpui::ui::grain::celebrate(Some(&moment), Some(&moment.agent_id), cx)
            })
            .map_err(|error| anyhow!("{error}"))
    }

    pub(super) fn run(&mut self, step: &Step) -> anyhow::Result<()> {
        let seconds = |at: usize| step.number(at).map(f64::from);
        let background = step.background;
        match step.verb.as_str() {
            "stage" | "window" | "replies" | "team" | "origin" | "signed-in" | "claude-version" => {
            }
            "tailnet" => crate::tailnet::turn(step)?,
            "settle" => self.settle(seconds(0).unwrap_or(3.))?,
            "hold" => {
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs_f64(seconds(0).unwrap_or(1.)) {
                    self.pump()?;
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            "use-window" => {
                let at: usize = step.text(0)?.parse()?;
                let windows = self.cx.update(|cx| cx.windows());
                self.window = *(windows.get(at.wrapping_sub(1))).with_context(|| {
                    format!("line {}: {} windows are open", step.line, windows.len())
                })?;
                self.bench = self.cx.update_window(self.window, |root, window, cx| {
                    window.activate_window();
                    let root = root.downcast::<gpui_kit::base::Root>().ok()?;
                    root.read(cx).view().clone().downcast().ok()
                })?;
            }
            "record" => self.recording = true,
            "wait" => self.wait(seconds(0).unwrap_or(1.))?,
            "cursor" => {
                let (to, _) = self.place(step, 0)?;
                (self.pointer.x, self.pointer.y) = to;
            }
            "move" => {
                let (to, _) = self.place(step, 0)?;
                self.glide(to, seconds(1), background)?;
            }
            "click" | "dclick" | "rclick" => {
                if !step.words.is_empty() {
                    let (to, _) = self.place(step, 0)?;
                    self.glide(to, seconds(1), false)?;
                    self.wait(0.09)?;
                }
                let button = if step.verb == "rclick" {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                self.click(button, if step.verb == "dclick" { 2 } else { 1 })?;
            }
            "press" => {
                self.press_to(1., 0.07)?;
                self.held = true;
                self.button(true, MouseButton::Left, 1)?;
                self.wait(0.08)?;
            }
            "release" => {
                self.button(false, MouseButton::Left, 1)?;
                self.held = false;
                self.press_to(0., 0.13)?;
            }
            "drag" => {
                let (to, _) = self.place(step, 0)?;
                self.mark("drag", None);
                self.press_to(1., 0.07)?;
                self.held = true;
                self.button(true, MouseButton::Left, 1)?;
                self.wait(0.1)?;
                self.glide(to, seconds(1), false)?;
                self.wait(0.08)?;
                self.button(false, MouseButton::Left, 1)?;
                self.held = false;
                self.press_to(0., 0.13)?;
            }
            "drop" => {
                let (to, _) = self.place(step, 0)?;
                let paths = (1..)
                    .map_while(|at| step.text(at).ok())
                    .map(sikemux_process::files::real_path)
                    .collect::<Result<_, _>>()
                    .with_context(|| format!("line {}: a file to drop", step.line))?;
                self.glide(to, None, false)?;
                let position = self.position();
                for event in [
                    FileDropEvent::Entered {
                        position,
                        paths: ExternalPaths(paths),
                    },
                    FileDropEvent::Pending { position },
                    FileDropEvent::Submit { position },
                ] {
                    self.dispatch(PlatformInput::FileDrop(event))?;
                    self.wait(0.1)?;
                }
            }
            "js" => {
                let script = step.text(0)?;
                #[cfg(target_os = "macos")]
                if let Some(stand_in) = &self.stand_in {
                    stand_in.run_script(script);
                }
                #[cfg(not(target_os = "macos"))]
                let _ = script;
                self.wait(0.1)?;
            }
            "type" => {
                let text = step.text(0)?.to_owned();
                self.type_text(&text, seconds(1).unwrap_or(15.))?;
            }
            "key" => {
                let name = step.text(0)?.to_owned();
                self.mark(if name == "enter" { "send" } else { "key" }, None);
                self.cx
                    .update_window(self.window, |_, window, cx| -> anyhow::Result<()> {
                        let keystroke = Keystroke::parse_with_os(&name, cx.platform_info().os)?;
                        window.dispatch_keystroke(keystroke.clone(), cx);
                        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                        Ok(())
                    })
                    .map_err(|error| anyhow!("{error}"))??;
                self.wait(0.2)?;
            }
            "modifiers" => {
                let mut modifiers = Modifiers::none();
                for held in step.text(0)?.split('-') {
                    match held {
                        "cmd" => modifiers.platform = true,
                        "ctrl" => modifiers.control = true,
                        "none" => {}
                        _ => bail!("line {}: modifiers cmd, ctrl or none", step.line),
                    }
                }
                self.dispatch(PlatformInput::ModifiersChanged(
                    gpui::ModifiersChangedEvent {
                        modifiers,
                        capslock: gpui::Capslock::default(),
                    },
                ))?;
                self.wait(0.3)?;
            }
            "zoom" => {
                if step.text(0)? == "out" {
                    let full = View {
                        x: 0.,
                        y: 0.,
                        width: self.stage.0,
                    };
                    self.zoom(full, seconds(1).unwrap_or(0.7), background)?;
                } else {
                    let (centre, rect) = self.place(step, 0)?;
                    let (view, duration) =
                        match (rect, step.words.first().is_some_and(|word| word.quoted)) {
                            (Some(rect), false) => {
                                let pad = 48.;
                                let fit = (self.stage.0 / (rect.2 + pad * 2.))
                                    .min(self.stage.1 / (rect.3 + pad * 2.));
                                (self.view_at(centre, fit), seconds(1))
                            }
                            _ => (
                                self.view_at(centre, step.number(1).unwrap_or(1.6)),
                                seconds(2),
                            ),
                        };
                    self.zoom(view, duration.unwrap_or(0.7), background)?;
                }
            }
            "pinch" => {
                let factor = step.number(0).unwrap_or(1.5);
                self.mark("pinch", Some(json!({ "by": factor })));
                let id = self.tween(seconds(1).unwrap_or(0.9), Motion::Pinch { factor });
                if !background {
                    self.until(id)?;
                }
            }
            "pan" | "scroll" => {
                let (dx, dy) = if step.verb == "scroll" {
                    (0., step.number(0).unwrap_or(-300.))
                } else {
                    match step.numbers(0).as_deref() {
                        Some([dx, dy]) => (*dx, *dy),
                        _ => bail!("line {}: pan DX,DY", step.line),
                    }
                };
                self.mark("pan", None);
                let id = self.tween(seconds(1).unwrap_or(0.8), Motion::Pan { dx, dy });
                if !background {
                    self.until(id)?;
                }
            }
            "shape" => {
                self.forced = match step.text(0)? {
                    "arrow" => Some(Shape::Arrow),
                    "hand" => Some(Shape::Hand),
                    "beam" => Some(Shape::Beam),
                    _ => None,
                };
                if let Some(shape) = self.forced {
                    self.pointer.shape = shape;
                } else {
                    self.sent = None;
                }
            }
            "mark" => self.mark(step.text(0)?, None),
            "staff" => {
                let account = self.signed_in.as_mut().ok_or_else(|| {
                    anyhow!("line {}: staff needs a signed-in account", step.line)
                })?;
                account.staff = true;
                account.flags = vec![sikemux_view::device::Flag::StaffFeed];
            }
            "updates" => {
                let channel = match step.text(0)? {
                    "stable" => sikemux_view::prefs::UpdateChannel::Stable,
                    "nightly" => sikemux_view::prefs::UpdateChannel::Nightly,
                    "staff" => sikemux_view::prefs::UpdateChannel::Staff,
                    other => anyhow::bail!("line {}: no update channel called {other}", step.line),
                };
                self.update = Some(sikemux_view::updates::UpdateStatus {
                    updates: true,
                    current: env!("CARGO_PKG_VERSION").into(),
                    checked: Some(sikemux_view::updates::UpdateCheck {
                        at: sikemux_process::clock::epoch_ms(),
                        channel,
                        error: None,
                    }),
                    ..Default::default()
                });
            }
            "retired" => self.least = Some(step.text(0)?.to_owned()),
            "settings" => {
                let name = step.text(0)?;
                let page = sikemux_gpui::settings::Page::named(name)
                    .ok_or_else(|| anyhow!("line {}: no settings page called {name}", step.line))?;
                let section: Option<&'static str> =
                    (step.text(1).ok()).map(|section| &*section.to_owned().leak());
                let bench = self.bench.clone().ok_or_else(|| anyhow!("no workbench"))?;
                self.cx
                    .update_window(self.window, |_, window, cx| {
                        bench.update(cx, |bench, cx| match section {
                            Some(section) => {
                                sikemux_gpui::settings::open_at(bench, page, section, window, cx)
                            }
                            None => sikemux_gpui::settings::open(bench, page, window, cx),
                        })
                    })
                    .map_err(|error| anyhow!("{error}"))?;
                self.wait(0.3)?;
            }
            "task" => {
                let title = step.text(0)?.to_owned();
                let bench = self.bench.clone().ok_or_else(|| anyhow!("no workbench"))?;
                self.cx
                    .update_window(self.window, |_, _, cx| {
                        bench.update(cx, |bench, cx| {
                            if title == "whole" {
                                bench.narrow_task(false, cx);
                                return anyhow::Ok(());
                            }
                            let id = bench.task_titled(&title).ok_or_else(|| {
                                anyhow!("line {}: no task titled {title}", step.line)
                            })?;
                            bench.open_task(id, cx);
                            Ok(())
                        })
                    })
                    .map_err(|error| anyhow!("{error}"))??;
                self.wait(0.3)?;
            }
            "still" => {
                self.still = Some(self.stills.join(format!("{}.png", step.text(0)?)));
                self.frame()?;
            }
            "calls" => {
                let path = step.text(0)?;
                let read = read_beside(&self.scenes, step, 0)?;
                let mut calls: Vec<sikemux_view::calls::PersonCall> = serde_json::from_slice(&read)
                    .with_context(|| format!("line {}: {path} holds no calls", step.line))?;
                let now = sikemux_process::clock::epoch_ms();
                for call in &mut calls {
                    call.raised_at = now.saturating_sub(call.raised_at);
                }
                self.calls = calls;
            }
            "shared" => {
                let share = (step.text(0)?.to_owned(), step.text(1)?.to_owned());
                self.shares.push(share);
            }
            "published" => {
                let link = (step.text(0)?.to_owned(), step.text(1)?.to_owned());
                self.published.push(link);
            }
            "servers" => {
                let listed = String::from_utf8(read_beside(&self.scenes, step, 0)?)?;
                self.servers = serde_json::from_str(&listed.replace("$team", &self.team_server))?;
                let (scenes, shared) = &self.scenes;
                self.logos = (self.servers.iter())
                    .flat_map(|server| &server.orgs)
                    .filter_map(|org| org.logo.clone())
                    .map(|logo| {
                        let path = resolve_scene_path(scenes, shared.as_deref(), &logo);
                        let png = std::fs::read(&path)
                            .with_context(|| format!("line {}: {}", step.line, path.display()))?;
                        Ok((logo, png))
                    })
                    .collect::<anyhow::Result<_>>()?;
            }
            #[cfg(feature = "drive")]
            "limits" => {
                let read = serde_json::from_slice(&read_beside(&self.scenes, step, 0)?)?;
                let staged =
                    crate::limits::staged(&read).with_context(|| format!("line {}", step.line))?;
                self.limits = Some(staged);
            }
            #[cfg(feature = "drive")]
            "server-card" => {
                let found = serde_json::from_slice(&read_beside(&self.scenes, step, 1)?)?;
                let bench = self.bench.clone().context("no window")?;
                let card = step.text(0)?;
                (self.cx.update(|cx| {
                    bench.update(cx, |bench, cx| {
                        sikemux_gpui::drive::stage_server_card(bench, card, found, cx)
                    })
                }))
                .map_err(|error| anyhow!("line {}: {error}", step.line))?;
            }
            // The film is built with `drive`; without it the step is unknown.
            #[cfg(feature = "drive")]
            "login-offer" => {
                let (site, title) = (step.text(0)?.to_owned(), step.text(1)?.to_owned());
                let (username, password) = (step.text(2)?.to_owned(), step.text(3)?.to_owned());
                let bench = self.bench.clone().ok_or_else(|| anyhow!("no workbench"))?;
                self.cx
                    .update_window(self.window, |_, _, cx| {
                        bench.update(cx, |bench, cx| {
                            bench.stage_login_offer(&site, &title, &username, &password, cx)
                        })
                    })
                    .map_err(|error| anyhow!("{error}"))?
                    .map_err(|error| anyhow!("line {}: {error}", step.line))?;
                self.wait(0.5)?;
            }
            "toast" => {
                let said = step.text(0)?.to_owned();
                self.cx
                    .update_window(self.window, |_, window, cx| {
                        gpui_kit::component::WindowExt::push_notification(
                            window,
                            sikemux_gpui::toast::success(said),
                            cx,
                        )
                    })
                    .map_err(|error| anyhow!("{error}"))?;
            }
            // The film is built with `drive`; without it the step is unknown.
            #[cfg(feature = "drive")]
            "voice" => {
                let words: Vec<String> = (0..)
                    .map_while(|at| step.text(at).ok().map(str::to_owned))
                    .collect();
                let bench = self.bench.clone().ok_or_else(|| anyhow!("no workbench"))?;
                self.cx
                    .update_window(self.window, |_, window, cx| {
                        bench.update(cx, |bench, cx| {
                            sikemux_gpui::drive::stage_voice(bench, &words, window, cx)
                        })
                    })
                    .map_err(|error| anyhow!("{error}"))?
                    .map_err(|error| anyhow!("line {}: {error}", step.line))?;
                self.wait(0.3)?;
            }
            "snap" => {
                let name = step.text(0)?;
                self.snap = Some(self.stills.join(format!("{name}.png")));
                self.frame()?;
                if step.text(1).is_ok_and(|scale| scale == "1x") {
                    self.snap_at_1x(&self.stills.join(format!("{name}-1x.png")))?;
                }
            }
            "opens" => {
                let (name, key) = (step.text(0)?.to_owned(), step.text(1)?.to_owned());
                self.opens(&name, &key, seconds(2).unwrap_or(5.))?;
            }
            "end" => {
                self.mark("end-card", None);
                let full = View {
                    x: 0.,
                    y: 0.,
                    width: self.stage.0,
                };
                if self.view != full {
                    self.zoom(full, 0.9, true)?;
                }
                let id = self.tween(0.9, Motion::End);
                self.until(id)?;
                self.wait(seconds(0).unwrap_or(2.2))?;
            }
            other => bail!("line {}: no step called {other}", step.line),
        }
        Ok(())
    }
}
