use super::*;

/// Mascot state (derived from thread state and passed to [`render_mascot`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum MascotMotion {
    /// Idle = low-frequency (5fps) dozing loop.
    Idle,
    /// Working = typing loop.
    Typing,
    /// Thinking (tail is a Thinking block) = thinking loop.
    Think,
    /// Just after a success = celebration (plays for a few seconds, then returns to Idle).
    Celebrate,
    /// Awaiting approval = praying (hands together, "please… let it through").
    Plead,
    /// Approval taking too long = panic with a hand on the cheek (more anxious).
    Worry,
}

pub(crate) struct MascotAtlases {
    pub(crate) idle: Arc<RenderImage>,
    pub(crate) doze: Arc<RenderImage>,
    pub(crate) typing: Arc<RenderImage>,
    pub(crate) think: Arc<RenderImage>,
    pub(crate) celebrate: Arc<RenderImage>,
    pub(crate) plead: Arc<RenderImage>,
    pub(crate) worry: Arc<RenderImage>,
}

/// **Embed the mascot PNGs in the binary** (from `assets/mascot/`).
///
/// **They must never be read from disk at runtime.** Until 2026-08-25, this code passed
/// `env!("CARGO_MANIFEST_DIR")` to `image::open` as a **runtime path**.
/// That only baked in the **build machine's path**, so distributed builds panicked on other people's PCs:
///
/// ```text
/// panicked at crates\agent_panel\src\agent_panel.rs:6946:
/// mascot asset D:\a\mycoder\mycoder\crates\agent_panel/assets/mascot\idle.png:
/// The specified path was not found. (os error 3)
/// ```
///
/// `D:\a\mycoder\mycoder` is a GitHub Actions runner path. **The v0.1.0 / v0.1.1
/// `.dmg` and `.zip` really failed to launch because of this** (confirmed by downloading the zip and testing on a real machine).
/// On the development machine that path exists, so it is a bug **impossible to notice locally**.
/// Fonts (`load_fonts` in `mycoder/src/main.rs`) and icons (the same `Assets`) had
/// used `include_bytes!` from the start, so the mascot alone was left behind.
macro_rules! mascot_bytes {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/mascot/",
            $name
        ))
        .as_slice()
    };
}

impl MascotAtlases {
    pub(crate) fn load() -> Self {
        Self {
            idle: load_mascot_atlas("idle.png", mascot_bytes!("idle.png"), 1),
            doze: load_mascot_atlas("doze-strip.png", mascot_bytes!("doze-strip.png"), 15),
            typing: load_mascot_atlas("typing-strip.png", mascot_bytes!("typing-strip.png"), 15),
            think: load_mascot_atlas("think-strip.png", mascot_bytes!("think-strip.png"), 15),
            celebrate: load_mascot_atlas(
                "celebrate-strip.png",
                mascot_bytes!("celebrate-strip.png"),
                15,
            ),
            plead: load_mascot_atlas("plead-strip.png", mascot_bytes!("plead-strip.png"), 15),
            worry: load_mascot_atlas("worry-strip.png", mascot_bytes!("worry-strip.png"), 15),
        }
    }

    pub(crate) fn image(&self, motion: MascotMotion, active: bool) -> &Arc<RenderImage> {
        match (motion, active) {
            (MascotMotion::Idle, false) => &self.idle,
            (MascotMotion::Idle, true) => &self.doze,
            (MascotMotion::Typing, _) => &self.typing,
            (MascotMotion::Think, _) => &self.think,
            (MascotMotion::Celebrate, _) => &self.celebrate,
            (MascotMotion::Plead, _) => &self.plead,
            (MascotMotion::Worry, _) => &self.worry,
        }
    }
}

pub(crate) fn mascot_atlases() -> &'static MascotAtlases {
    static ATLASES: std::sync::OnceLock<MascotAtlases> = std::sync::OnceLock::new();
    ATLASES.get_or_init(MascotAtlases::load)
}

/// Expand an embedded PNG (`mascot_bytes!`) into a sequence of frames.
///
/// `name` is only a diagnostic display name (**never resolved as a path**). Panicking here is
/// limited to "a PNG committed to the repository is corrupt", a programming error fixed at build time, and
/// **does not depend on the runtime environment** (previously it crashed on "file not found" and was environment-dependent).
pub(crate) fn load_mascot_atlas(
    name: &str,
    bytes: &'static [u8],
    frame_count: usize,
) -> Arc<RenderImage> {
    let mut source = image::load_from_memory(bytes)
        .unwrap_or_else(|error| panic!("mascot asset {name}: {error}"))
        .into_rgba8();
    // GPUI's RenderImage expects BGRA byte order, so swap the RGBA returned by `image`
    // (otherwise R and B are swapped and the warm-colored mascot appears blue). See gpui elements/img.rs.
    for pixel in source.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let frame_width = source.width() / frame_count as u32;
    let mut frames = Vec::with_capacity(frame_count);
    for frame in 0..frame_count {
        let image = image::imageops::crop_imm(
            &source,
            frame as u32 * frame_width,
            0,
            frame_width,
            source.height(),
        )
        .to_image();
        frames.push(image::Frame::new(image));
    }
    Arc::new(RenderImage::new(frames))
}

pub(crate) fn mascot_canvas(
    motion: MascotMotion,
    active: bool,
    height: f32,
    tick: u64,
) -> gpui::AnyElement {
    const FRAME_COUNT: usize = 15;
    let width = height * 60.0 / 72.0;
    let image = mascot_atlases().image(motion, active).clone();
    let frame = if active {
        tick as usize % FRAME_COUNT
    } else {
        0
    };
    div()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let _ =
                        window.paint_image(bounds, bounds, Corners::default(), image, frame, false);
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Fixed-size braille spinner. The timer notifies only this Entity, never rebuilding the parent AgentPanel or
/// visible transcript entries. With reduce motion or an inactive window, it stays on the first frame.
pub(crate) struct BrailleSpinnerView {
    pub(crate) diameter: f32,
    pub(crate) color: Hsla,
    pub(crate) tick: usize,
    pub(crate) ticker: bool,
    pub(crate) last_rendered_at: Option<std::time::Instant>,
}

impl BrailleSpinnerView {
    pub(crate) const FRAMES: [&'static str; 10] =
        ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

    pub(crate) fn new(diameter: f32, color: Hsla) -> Self {
        Self {
            diameter,
            color,
            tick: 0,
            ticker: false,
            last_rendered_at: None,
        }
    }

    pub(crate) fn set_color(&mut self, color: Hsla, cx: &mut Context<Self>) {
        if self.color != color {
            self.color = color;
            cx.notify();
        }
    }

    pub(crate) fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker || cx.reduce_motion() {
            return;
        }
        self.ticker = true;
        cx.spawn(async move |spinner, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let next = spinner.update(cx, |spinner, cx| {
                let visible = !cx.reduce_motion()
                    && spinner
                        .last_rendered_at
                        .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(350));
                if !visible {
                    spinner.tick = 0;
                    spinner.ticker = false;
                    return false;
                }
                spinner.tick = (spinner.tick + 1) % Self::FRAMES.len();
                cx.notify();
                true
            });
            let Ok(true) = next else {
                break;
            };
        })
        .detach();
    }
}

impl Render for BrailleSpinnerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active() && !cx.reduce_motion();
        self.last_rendered_at = Some(std::time::Instant::now());
        if active {
            self.ensure_ticker(cx);
        } else {
            self.tick = 0;
        }
        let outer = self.diameter + 6.0;
        let slot = self.diameter + 4.0;
        div()
            .size(px(outer))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(slot))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(slot))
                    .line_height(px(slot))
                    .text_color(self.color)
                    .child(Self::FRAMES[self.tick]),
            )
    }
}

/// Mascot with a fixed size and independent invalidation boundary. Notifies neither the parent AgentPanel nor Workspace,
/// repainting only its own atlas frames at 5fps while dozing and 10fps while working.
pub struct MascotView {
    pub(crate) motion: MascotMotion,
    pub(crate) active: bool,
    pub(crate) height: f32,
    pub(crate) tick: u64,
    pub(crate) ticker: bool,
    pub(crate) last_rendered_at: Option<std::time::Instant>,
}

/// Fleet-wide activity snapshot that selects the mascot pose.
/// Priority: long-blocked > blocked > working > idle.
#[derive(Clone, Copy, Debug, Default)]
pub struct FleetActivity {
    pub any_blocked: bool,
    pub blocked_long: bool,
    pub any_working: bool,
}

impl MascotView {
    pub fn new(height: f32) -> Self {
        Self {
            motion: MascotMotion::Idle,
            active: true,
            height,
            tick: 0,
            ticker: false,
            last_rendered_at: None,
        }
    }

    /// Render height (scale of the atlas frame). Shrinking only the parent container clips the picture, so set it here.
    pub(crate) fn set_height(&mut self, height: f32, cx: &mut Context<Self>) {
        if (self.height - height).abs() < 0.5 {
            return;
        }
        self.height = height;
        cx.notify();
    }

    pub(crate) fn set_state(&mut self, motion: MascotMotion, active: bool, cx: &mut Context<Self>) {
        let active = active && !cx.reduce_motion();
        let needs_restart = active && !self.ticker;
        if active {
            // Marker that the parent inserted this Entity into the real View tree. While hidden, even set_state does not arrive.
            self.last_rendered_at = Some(std::time::Instant::now());
        }
        if self.motion == motion && self.active == active && !needs_restart {
            return;
        }
        self.motion = motion;
        self.active = active;
        if !active {
            self.tick = 0;
        }
        cx.notify();
    }

    pub fn set_fleet_state(&mut self, fleet: FleetActivity, active: bool, cx: &mut Context<Self>) {
        let motion = if fleet.blocked_long {
            MascotMotion::Worry
        } else if fleet.any_blocked {
            MascotMotion::Plead
        } else if fleet.any_working {
            MascotMotion::Typing
        } else {
            MascotMotion::Idle
        };
        self.set_state(motion, active, cx);
    }

    pub(crate) fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker || !self.active {
            return;
        }
        self.ticker = true;
        cx.spawn(async move |mascot, cx| loop {
            let next_delay = mascot.update(cx, |mascot, cx| {
                let visible = mascot.active
                    && mascot
                        .last_rendered_at
                        .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(750));
                if !visible {
                    mascot.ticker = false;
                    return None;
                }
                mascot.tick = mascot.tick.wrapping_add(1);
                cx.notify();
                Some(std::time::Duration::from_millis(
                    if mascot.motion == MascotMotion::Idle {
                        200
                    } else {
                        100
                    },
                ))
            });
            let Ok(Some(delay)) = next_delay else {
                break;
            };
            cx.background_executor().timer(delay).await;
        })
        .detach();
    }
}

impl Render for MascotView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active() && self.active && !cx.reduce_motion();
        if active != self.active {
            self.active = active;
        }
        self.last_rendered_at = Some(std::time::Instant::now());
        if active {
            self.ensure_ticker(cx);
        }
        mascot_canvas(self.motion, active, self.height, self.tick)
    }
}

/// One-line preview of collapsed Thinking (first line cut at ~64 chars with … appended if there is more).
pub(crate) fn thought_preview(text: &str) -> SharedString {
    let first_line = text.lines().next().unwrap_or("").trim();
    let preview: String = first_line.chars().take(64).collect();
    let truncated = first_line.chars().count() > 64 || text.lines().nth(1).is_some();
    if truncated {
        format!("{preview}…").into()
    } else {
        preview.into()
    }
}

/// One-line preview of thinking during generation = **the tail being written now**. Using [`thought_preview`], which shows the first line,
/// would make the display look frozen while writing line 2 onward, so show the last 64 chars of the last non-empty line.
pub(crate) fn thought_live_preview(text: &str) -> SharedString {
    let last_line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let length = last_line.chars().count();
    if length > 64 {
        let tail: String = last_line.chars().skip(length - 64).collect();
        format!("…{tail}").into()
    } else {
        last_line.to_string().into()
    }
}

/// Hide trailing "almost a GFM table delimiter row" (`|---|--`, etc.) from Markdown while generating.
/// Until the delimiter row is complete it is drawn as the second line of the same paragraph as the header, and the moment it is complete it is
/// reinterpreted as a table (one header line) and the height shrinks, briefly moving the tail-following transcript. Hiding it until the newline arrives
/// makes the height only grow ("one paragraph line → table").
pub(crate) fn hold_back_partial_table_delimiter(text: SharedString) -> SharedString {
    let Some(line_start) = text.rfind('\n').map(|index| index + 1) else {
        return text;
    };
    let last_line = text[line_start..].trim();
    let is_delimiter_fragment = !last_line.is_empty()
        && last_line
            .chars()
            .all(|character| matches!(character, '|' | '-' | ':' | ' '));
    let follows_table_header = text[..line_start]
        .lines()
        .next_back()
        .is_some_and(|line| line.contains('|'));
    if is_delimiter_fragment && follows_table_header {
        text[..line_start].to_string().into()
    } else {
        text
    }
}

/// Thread state dot (shared by tabs / List / beacon / rail / footer / ⌘O, #). **Hue is always the thread
/// identity color** (UI-SPEC §1.3) and state is shown by shape (color is never used for state, matching the mock glyphs):
/// Idle = faint (○) / Working = **spinning braille** (⠋, visible generation) / Done = ring (✓) / Blocked = **half circle** (◐; interrupted Done is hollow).
/// Motion is limited to the Working spinner and the mascot; dots for other states are static.
/// Always reserve the ring frame space so layout does not shift when the state changes.
pub fn activity_dot(
    id: impl Into<gpui::ElementId>,
    diameter: f32,
    color: Hsla,
    activity: ThreadActivity,
) -> gpui::AnyElement {
    // Working = spinning braille spinner (a herdr-derived shape; color stays the thread identity color, §1.3).
    if matches!(activity, ThreadActivity::Working) {
        return working_spinner(id, diameter, color);
    }
    let half = matches!(activity, ThreadActivity::Blocked); // awaiting approval = half circle (mock ◐)
    let dim = matches!(activity, ThreadActivity::Idle);
    let hollow = matches!(activity, ThreadActivity::Done { interrupted: true });

    let dot = if half {
        // Awaiting approval (Blocked) = half circle (a dome with the diameter as its base). Show state by shape, not color (§1.3, mock ◐).
        // The corner radius collapses at small sizes (7px becomes a horizontal capsule), so **clip a full circle to a box half its height** to show only the upper half,
        // giving a crisp half circle at any size, vertically centered within the frame.
        div()
            .w(px(diameter))
            .h(px(diameter / 2.0))
            .overflow_hidden()
            .flex_none()
            .child(
                div()
                    .size(px(diameter))
                    .rounded(px(diameter / 2.0))
                    .bg(color),
            )
    } else {
        let base = div()
            .size(px(diameter))
            .rounded(px(diameter / 2.0))
            .flex_none();
        if hollow {
            base.border_1().border_color(color) // Done ended by interruption is hollow (no fill, outline only)
        } else {
            base.bg(color)
        }
    };

    let outer = diameter + 6.0;
    let framed = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(outer))
        .child(dot);

    if dim {
        framed.opacity(0.35).into_any_element()
    } else {
        framed.into_any_element()
    }
}

/// Working braille spinner. As the main "generating" indicator it **spins** (other state dots are static; motion belongs to
/// the mascot). `with_animation`'s repeat spins it only while this element is drawn; on transition to Idle,
/// activity_dot switches to another glyph, the animation stops and idle stays at 0%. The outer frame has the same size as `activity_dot`,
/// so layout is unchanged on state transitions. `id` is unique per dot so multiple spinners spin independently.
pub fn working_spinner(
    id: impl Into<gpui::ElementId>,
    diameter: f32,
    color: Hsla,
) -> gpui::AnyElement {
    // Cycle through 10 braille frames (U+280B family) at a fixed period; quantize the 0→1 delta repeat into a frame number.
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let outer = diameter + 6.0; // same outer frame size as activity_dot
    let slot = diameter + 4.0; // one frame's box (glyph centered)
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(outer))
        .child(
            div()
                .w(px(slot))
                .h(px(slot))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(slot))
                .line_height(px(slot))
                .text_color(color)
                .with_animation(
                    id.into(),
                    Animation::new(std::time::Duration::from_millis(900))
                        .repeat()
                        .with_max_fps(10.0),
                    |element, delta| {
                        let frame = ((delta * FRAMES.len() as f32) as usize).min(FRAMES.len() - 1);
                        element.child(FRAMES[frame])
                    },
                ),
        )
        .into_any_element()
}

/// Brand icon of the agent a thread talks to (for tabs / List rows / composer agent pill and selector menu). Agents without a brand asset
/// get a rounded monogram instead (same as the settings screen, source `AgentKind::brand`). The icon identifies "which agent",
/// a different axis from the thread color (which thread). SVG does not inherit the parent's text_color, so set it directly.
pub fn agent_badge(label: &str, size: f32) -> gpui::AnyElement {
    // Non-built-in names are settings-added agents (H1): the name's initial on a single-color background (same as settings).
    let (icon, monogram, brand) = AgentKind::by_label(label)
        .map(|agent| {
            let (icon, monogram, brand) = agent.brand();
            (icon, monogram.to_string(), brand)
        })
        .unwrap_or_else(|| {
            (
                None,
                acp_client::custom::monogram_for(label),
                acp_client::custom::CUSTOM_BRAND_COLOR,
            )
        });
    match icon {
        Some(path) => svg()
            .path(path)
            .size(px(size))
            .flex_none()
            .text_color(gpui::rgb(brand))
            .into_any_element(),
        None => div()
            .flex_none()
            .size(px(size))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgb(brand))
            .text_size(px(size * 0.55))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::white())
            .child(SharedString::from(monogram))
            .into_any_element(),
    }
}
