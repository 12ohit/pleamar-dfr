//! `pleamar::Platform` and `pleamar::Frames` offscreen implementation,
//! staging texture readback, rotation, touch forwarding, and action watching.

use crate::{FnStateSource, PixelShiftSource, RenderConfig, RenderError, RenderShutdown, Result};
use pleamar::scene::{Surface, ToRender};
use pleamar::{Frames, NewSheet, Platform, PlatformWindow, Target, View, wgpu};
use pleamar_dfr_hal::{
    DisplayBackend, DisplayGeometry, FrameSlice, KeyAction, KeyCode, KeyEmitter, Orientation,
    PixelFormat, PixelShiftSettings, TouchEvent, TouchInputBackend, TouchPhase, TouchbarVariant,
    transform_frame,
};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Summary returned by [`validate_scene`] after compiling a `.plm` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneSummary {
    pub prop_count: usize,
    pub instr_count: usize,
    pub rule_count: usize,
    pub zone_count: usize,
    pub fact_count: usize,
    pub text_count: usize,
    pub surface_count: usize,
}

/// Outbound action parsed from a scene's watched `dfr_*` fact or text update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionEvent {
    /// Emit a single key press, release, or tap through [`KeyEmitter`].
    Key { key: KeyCode, action: KeyAction },
    /// Emit a modifier+key shortcut combination through [`KeyEmitter`].
    Shortcut {
        modifiers: Vec<KeyCode>,
        key: KeyCode,
    },
}

/// Compiles and validates a `.plm` file using Pleamar's parser without starting `wgpu`.
pub fn validate_scene(path: &Path) -> Result<SceneSummary> {
    let path_str = path
        .to_str()
        .ok_or_else(|| RenderError::Config("scene path is not valid UTF-8".into()))?;
    let scene = pleamar::read_scene(path_str).map_err(RenderError::Scene)?;
    let (props, instrs, rules, zones, facts, texts) = pleamar::scene_counts(&scene);
    Ok(SceneSummary {
        prop_count: props,
        instr_count: instrs,
        rule_count: rules,
        zone_count: zones,
        fact_count: facts,
        text_count: texts,
        surface_count: scene.surfaces.len(),
    })
}

/// Prints the exact `.plm` vocabulary accepted by the embedded Pleamar compiler and exits.
pub fn print_grammar() -> ! {
    pleamar::run_with(vec!["--grammar".to_owned()]);
    std::process::exit(0);
}

/// Prints an upstream Pleamar documentation topic (`reference`, `guide`, `recipes`,
/// `logic`, `measuring`, `limitations`) from the embedded Pleamar crate and exits.
pub fn print_upstream_docs(topic: &str) -> ! {
    pleamar::run_with(vec!["--docs".to_owned(), topic.to_owned()]);
    std::process::exit(0);
}

/// Runs a `.plm` scene headless via Pleamar's `wgpu` renderer, presenting rotated/packed
/// frames into `display` and forwarding touch events and watched `dfr_*` key actions.
///
/// Note: `pleamar::run_with` owns the process lifecycle and terminates via `_exit` once
/// the scene finishes (after invoking `provide_before_quit` to flush `display`).
pub fn run_scene(
    config: RenderConfig,
    display: Arc<Mutex<Box<dyn DisplayBackend>>>,
    touch_input: Option<Arc<Mutex<Box<dyn TouchInputBackend>>>>,
    key_emitter: Option<Arc<Mutex<Box<dyn KeyEmitter>>>>,
    shutdown: RenderShutdown,
) -> Result<()> {
    if !config.scene_path.is_file() {
        return Err(RenderError::Config(format!(
            "scene file does not exist: {}",
            config.scene_path.display()
        )));
    }
    let scene_str = config
        .scene_path
        .to_str()
        .ok_or_else(|| RenderError::Config("scene path is not valid UTF-8".into()))?
        .to_owned();

    let answer_as = config
        .answer_as
        .clone()
        .unwrap_or_else(|| format!("pleamar-dfr-{}", std::process::id()));

    let mut args = vec![
        "--scene".to_owned(),
        scene_str,
        "--no-hud".to_owned(),
        "--stall".to_owned(),
        "0".to_owned(),
        "--fps".to_owned(),
        config.fps.clamp(1, 240).to_string(),
        "--answer-as".to_owned(),
        answer_as.clone(),
    ];
    if config.reduced_motion {
        args.push("--reduced-motion".to_owned());
    }
    if config.no_permissions {
        args.push("--no-permissions".to_owned());
    }
    if let Some(secs) = config.seconds {
        args.push("--seconds".to_owned());
        args.push(secs.to_string());
    }

    let flush_display = display.clone();
    pleamar::provide_before_quit(Box::new(move || {
        if let Ok(mut d) = flush_display.lock() {
            let _ = d.flush();
        }
    }));

    let mut platform = DfrPlatform::new(
        display,
        touch_input,
        key_emitter,
        answer_as,
        config.fps.clamp(1, 240),
        config.action_prefix,
        config.touch_poll_interval,
        config.fn_state_source,
        config.touchbar_variant,
        config.pixel_shift,
        config.pixel_shift_source,
        shutdown,
    );
    platform.set_event_driven(config.event_driven);
    pleamar::provide_platform(Box::new(platform));
    pleamar::run_with(args);
    Ok(())
}

/// Computes the `(fact_name, value_string)` pairs pushed to Pleamar for the active
/// `[pixel_shift]` configuration and display `geometry`.
#[must_use]
pub fn safe_area_facts(
    geometry: DisplayGeometry,
    settings: &PixelShiftSettings,
) -> [(&'static str, String); 5] {
    let safe = settings.safe_area(geometry.logical_width, geometry.logical_height);
    [
        (
            "pixel_shift_enabled",
            if settings.enabled { "true" } else { "false" }.to_owned(),
        ),
        ("safe_inset_x", safe.inset_x.to_string()),
        ("safe_inset_y", safe.inset_y.to_string()),
        ("safe_width", safe.width.to_string()),
        ("safe_height", safe.height.to_string()),
    ]
}

fn send_safe_area_facts(
    to_render: &Sender<ToRender>,
    geometry: DisplayGeometry,
    settings: &PixelShiftSettings,
) -> bool {
    for (name, value) in safe_area_facts(geometry, settings) {
        if to_render.send(ToRender::ExternalFact(name, value)).is_err() {
            return false;
        }
    }
    true
}

/// Custom [`pleamar::Platform`] hosting the offscreen Touch Bar sheet.
pub struct DfrPlatform {
    display: Arc<Mutex<Box<dyn DisplayBackend>>>,
    touch_input: Option<Arc<Mutex<Box<dyn TouchInputBackend>>>>,
    key_emitter: Option<Arc<Mutex<Box<dyn KeyEmitter>>>>,
    answer_as: String,
    fps: u32,
    action_prefix: String,
    touch_poll_interval: Duration,
    event_driven: bool,
    fn_state_source: Option<FnStateSource>,
    touchbar_variant: Option<TouchbarVariant>,
    pixel_shift: PixelShiftSettings,
    pixel_shift_source: Option<PixelShiftSource>,
    shutdown: RenderShutdown,
}

impl DfrPlatform {
    /// Creates a new [`DfrPlatform`] bound to HAL backends.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        display: Arc<Mutex<Box<dyn DisplayBackend>>>,
        touch_input: Option<Arc<Mutex<Box<dyn TouchInputBackend>>>>,
        key_emitter: Option<Arc<Mutex<Box<dyn KeyEmitter>>>>,
        answer_as: String,
        fps: u32,
        action_prefix: String,
        touch_poll_interval: Duration,
        fn_state_source: Option<FnStateSource>,
        touchbar_variant: Option<TouchbarVariant>,
        pixel_shift: PixelShiftSettings,
        pixel_shift_source: Option<PixelShiftSource>,
        shutdown: RenderShutdown,
    ) -> Self {
        Self {
            display,
            touch_input,
            key_emitter,
            answer_as,
            fps: fps.clamp(1, 240),
            action_prefix,
            touch_poll_interval,
            event_driven: false,
            fn_state_source,
            touchbar_variant,
            pixel_shift,
            pixel_shift_source,
            shutdown,
        }
    }

    /// Configures whether [`DfrPlatform::run`] blocks on [`RenderShutdown::notify_event`]
    /// instead of sleeping `touch_poll_interval` between empty polls.
    pub fn set_event_driven(&mut self, event_driven: bool) {
        self.event_driven = event_driven;
    }
}

impl Platform for DfrPlatform {
    fn run(
        self: Box<Self>,
        surfaces: Vec<Surface>,
        _extra_height: u32,
        _instance: wgpu::Instance,
        to_render: Sender<ToRender>,
    ) {
        let geometry = self
            .display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .geometry();
        let (surface_idx, origin) = surfaces
            .iter()
            .enumerate()
            .find(|(_, s)| !s.lock_screen && s.instance == 0)
            .map_or((0, (0.0, 0.0)), |(idx, s)| (idx, s.origin));

        let sheet_id = 0u32;
        let frames = OffscreenFrames::new(
            sheet_id,
            geometry,
            self.fps,
            self.display.clone(),
            to_render.clone(),
        );

        let _ = to_render.send(ToRender::Sheet(Box::new(NewSheet {
            id: sheet_id,
            target: Target::Frames(Box::new(frames)),
            window: Box::new(DfrWindow),
            scale: 1.0,
            size: (geometry.logical_width, geometry.logical_height),
            mhz: (self.fps * 1000) as i32,
            name: "pleamar-dfr".to_owned(),
            view: View {
                surface: surface_idx,
                popup: None,
                origin,
                size: (
                    geometry.logical_width as f32,
                    geometry.logical_height as f32,
                ),
            },
        })));

        let fallback_variant = if geometry.logical_width < 2170 {
            if geometry.logical_height >= 64 {
                TouchbarVariant::AppleSilicon
            } else {
                TouchbarVariant::T2Esc
            }
        } else {
            TouchbarVariant::T2NoEsc
        };
        let variant = self.touchbar_variant.unwrap_or(fallback_variant);
        let _ = to_render.send(ToRender::ExternalFact(
            "touchbar_variant",
            variant.as_str().to_owned(),
        ));
        let _ = to_render.send(ToRender::ExternalFact(
            "has_physical_esc",
            if variant.has_physical_esc() {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        ));
        let _ = send_safe_area_facts(&to_render, geometry, &self.pixel_shift);

        if let Some(emitter) = self.key_emitter.clone() {
            spawn_action_watcher(
                self.answer_as.clone(),
                self.action_prefix.clone(),
                emitter,
                self.shutdown.clone(),
            );
        }

        let mut touch_bridge = TouchBridge::default();
        let mut touch_buf = Vec::with_capacity(16);
        let debug_touch = std::env::var_os("PLEAMAR_DFR_DEBUG_TOUCH").is_some();

        while !self.shutdown.is_triggered() {
            let token = self.shutdown.event_token();
            if let Some(fn_src) = &self.fn_state_source
                && let Some(held) = fn_src()
                && to_render
                    .send(ToRender::ExternalFact(
                        "fn_held",
                        if held { "true" } else { "false" }.to_owned(),
                    ))
                    .is_err()
            {
                return;
            }
            if let Some(ps_src) = &self.pixel_shift_source
                && let Some(settings) = ps_src()
                && !send_safe_area_facts(&to_render, geometry, &settings)
            {
                return;
            }
            if let Some(touch_input) = &self.touch_input {
                touch_buf.clear();
                if let Ok(mut backend) = touch_input.lock()
                    && backend.poll_events(&mut touch_buf).is_ok()
                {
                    for ev in &touch_buf {
                        if debug_touch {
                            eprintln!(
                                "pleamar-dfr · rx touch slot={} {:?} xy=({:.1},{:.1})",
                                ev.slot, ev.phase, ev.x, ev.y
                            );
                        }
                        for msg in touch_bridge.translate(*ev) {
                            if to_render.send(msg).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
            let wait = (!self.event_driven).then_some(self.touch_poll_interval);
            self.shutdown.wait_for_event_since(token, wait);
        }
    }
}

struct DfrWindow;

impl PlatformWindow for DfrWindow {
    fn update_input_region(&self, _: &[[i32; 4]]) {}
    fn cursor(&self, _: pleamar::scene::Cursor) {}
    fn keyboard(&self, _: pleamar::scene::Keyboard) {}
}

/// [`pleamar::Frames`] implementation rendering into offscreen `wgpu::Texture`s,
/// copying back via a cached staging buffer, rotating/packing, and presenting to [`DisplayBackend`].
pub struct OffscreenFrames {
    sheet_id: u32,
    geometry: DisplayGeometry,
    fps: u32,
    textures: Vec<wgpu::Texture>,
    staging: Option<wgpu::Buffer>,
    staging_row_bytes: u32,
    latest: Option<usize>,
    bgra_scratch: Vec<u8>,
    phys_scratch: Vec<u8>,
    display: Arc<Mutex<Box<dyn DisplayBackend>>>,
    to_render: Sender<ToRender>,
}

impl OffscreenFrames {
    /// Creates an offscreen frame target matching `geometry`.
    #[must_use]
    pub fn new(
        sheet_id: u32,
        geometry: DisplayGeometry,
        fps: u32,
        display: Arc<Mutex<Box<dyn DisplayBackend>>>,
        to_render: Sender<ToRender>,
    ) -> Self {
        let logical_bytes = geometry.logical_byte_len();
        let phys_bytes = geometry.physical_byte_len();
        Self {
            sheet_id,
            geometry,
            fps: fps.clamp(1, 240),
            textures: Vec::new(),
            staging: None,
            staging_row_bytes: 0,
            latest: None,
            bgra_scratch: vec![0u8; logical_bytes],
            phys_scratch: vec![0u8; phys_bytes],
            display,
            to_render,
        }
    }

    fn ensure_resources(&mut self, device: &wgpu::Device) {
        let w = self.geometry.logical_width.max(1);
        let h = self.geometry.logical_height.max(1);
        if self.textures.is_empty() {
            for idx in 0..2 {
                self.textures
                    .push(device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(if idx == 0 {
                            "pleamar-dfr frame 0"
                        } else {
                            "pleamar-dfr frame 1"
                        }),
                        size: wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Bgra8Unorm,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    }));
            }
        }
        if self.staging.is_none() {
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let row_bytes = (w * 4).div_ceil(align) * align;
            self.staging_row_bytes = row_bytes;
            self.staging = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pleamar-dfr readback staging"),
                size: u64::from(row_bytes) * u64::from(h),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
    }
}

impl Frames for OffscreenFrames {
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        _modifiers: &[u64],
    ) -> Option<(usize, wgpu::Texture)> {
        self.ensure_resources(device);
        let idx = self.latest.map_or(0, |last| 1 - last);
        Some((idx, self.textures[idx].clone()))
    }

    fn present(
        &mut self,
        which: usize,
        _done: wgpu::SubmissionIndex,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        changed: Option<[u32; 4]>,
    ) {
        self.latest = Some(which);
        let w = self.geometry.logical_width;
        let h = self.geometry.logical_height;
        if w == 0 || h == 0 {
            return;
        }
        self.ensure_resources(device);

        let Some(staging) = self.staging.as_ref() else {
            return;
        };
        let row_bytes = self.staging_row_bytes;

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pleamar-dfr readback"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.textures[which],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let copy_idx = queue.submit(Some(encoder.finish()));

        let mapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = mapped.clone();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                flag.store(res.is_ok(), std::sync::atomic::Ordering::Release);
            });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: Some(copy_idx),
            timeout: Some(Duration::from_secs(2)),
        });

        if mapped.load(std::sync::atomic::Ordering::Acquire) {
            if let Ok(view) = staging.slice(..).get_mapped_range() {
                let tight_row = w as usize * 4;
                if row_bytes as usize == tight_row {
                    self.bgra_scratch
                        .copy_from_slice(&view[..tight_row * h as usize]);
                } else {
                    for y in 0..h as usize {
                        let src_off = y * row_bytes as usize;
                        let dst_off = y * tight_row;
                        self.bgra_scratch[dst_off..dst_off + tight_row]
                            .copy_from_slice(&view[src_off..src_off + tight_row]);
                    }
                }
            }
            staging.unmap();

            if transform_frame(
                &self.bgra_scratch,
                w,
                h,
                PixelFormat::Bgra8888,
                self.geometry.pixel_format,
                self.geometry.native_orientation,
                &mut self.phys_scratch,
            )
            .is_ok()
            {
                let (pw, ph) = self.geometry.physical_dimensions();
                let dirty_rect =
                    changed.map(|r| rotate_dirty_rect(r, w, h, self.geometry.native_orientation));
                if let Ok(mut disp) = self.display.lock() {
                    let _ = disp.present_frame(FrameSlice {
                        width: pw,
                        height: ph,
                        format: self.geometry.pixel_format,
                        data: &self.phys_scratch,
                        dirty_rect,
                    });
                }
            }
        }

        let _ = self.to_render.send(ToRender::Frame(self.sheet_id));
        let _ = self.to_render.send(ToRender::Shown(
            self.sheet_id,
            Instant::now(),
            Duration::from_secs_f64(1.0 / f64::from(self.fps)),
        ));
    }

    fn whole_screen(&self) -> bool {
        true
    }
}

/// Converts a logical dirty rectangle `[x, y, width, height]` into rotated physical
/// panel coordinates.
#[must_use]
pub fn rotate_dirty_rect(
    rect: [u32; 4],
    logical_w: u32,
    logical_h: u32,
    rotation: Orientation,
) -> [u32; 4] {
    let x = rect[0].min(logical_w);
    let y = rect[1].min(logical_h);
    let w = rect[2].min(logical_w - x);
    let h = rect[3].min(logical_h - y);
    match rotation {
        Orientation::Deg0 => [x, y, w, h],
        Orientation::Deg90 => [logical_h - (y + h), x, h, w],
        Orientation::Deg180 => [logical_w - (x + w), logical_h - (y + h), w, h],
        Orientation::Deg270 => [y, logical_w - (x + w), h, w],
    }
}

/// Converts HAL [`TouchEvent`]s into Pleamar pointer/button messages while locking
/// onto the active primary touch slot.
#[derive(Debug, Default)]
pub struct TouchBridge {
    active_slot: Option<u32>,
}

impl TouchBridge {
    /// Translates one [`TouchEvent`] into zero or more [`ToRender`] messages.
    pub fn translate(&mut self, event: TouchEvent) -> Vec<ToRender> {
        match event.phase {
            TouchPhase::Down => {
                if self.active_slot.is_some() {
                    return Vec::new();
                }
                self.active_slot = Some(event.slot);
                vec![
                    ToRender::Pointer(Some((event.x, event.y))),
                    ToRender::Button(0, true),
                ]
            }
            TouchPhase::Move => {
                if self.active_slot != Some(event.slot) {
                    return Vec::new();
                }
                vec![ToRender::Pointer(Some((event.x, event.y)))]
            }
            TouchPhase::Up | TouchPhase::Cancel => {
                if self.active_slot != Some(event.slot) {
                    return Vec::new();
                }
                self.active_slot = None;
                vec![
                    ToRender::Pointer(Some((event.x, event.y))),
                    ToRender::Button(0, false),
                    ToRender::Pointer(None),
                ]
            }
        }
    }
}

fn pleamar_socket_path(scene: &str) -> PathBuf {
    let dir = match std::env::var("PLEAMAR_SOCKETS")
        .ok()
        .filter(|d| !d.is_empty())
    {
        Some(d) => PathBuf::from(d),
        None => Path::new(
            &std::env::var("XDG_RUNTIME_DIR")
                .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned()),
        )
        .join("pleamar"),
    };
    dir.join(format!("{scene}.sock"))
}

fn spawn_action_watcher(
    answer_as: String,
    prefix: String,
    emitter: Arc<Mutex<Box<dyn KeyEmitter>>>,
    shutdown: RenderShutdown,
) {
    let _ = std::thread::Builder::new()
        .name("dfr-action-watch".into())
        .spawn(move || {
            let sock = pleamar_socket_path(&answer_as);
            let mut stream = None;
            for _ in 0..100 {
                if shutdown.is_triggered() {
                    return;
                }
                if let Ok(s) = UnixStream::connect(&sock) {
                    stream = Some(s);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let Some(mut stream) = stream else {
                return;
            };
            if writeln!(stream, "watch 0 {prefix}").is_err() {
                return;
            }
            let reader = BufReader::new(stream);
            for line in reader.lines() {
                if shutdown.is_triggered() {
                    break;
                }
                let Ok(line) = line else { break };
                if let Some(event) = parse_watch_line(&line, &prefix)
                    && let Ok(mut k) = emitter.lock()
                {
                    match event {
                        ActionEvent::Key { key, action } => {
                            let _ = k.emit_key(key, action);
                        }
                        ActionEvent::Shortcut { modifiers, key } => {
                            let _ = k.emit_shortcut(&modifiers, key);
                        }
                    }
                }
            }
        });
}

/// Parses a `watch 0 <prefix>` output line (`"text dfr_action 1:tap:esc"` or
/// `"fact dfr_key_esc 1"`) into an [`ActionEvent`].
#[must_use]
pub fn parse_watch_line(line: &str, prefix: &str) -> Option<ActionEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('?') {
        return None;
    }
    let mut parts = trimmed.splitn(3, ' ');
    let kind = parts.next()?;
    let name = parts.next()?;
    let value = parts.next()?;
    let short_name = name.strip_prefix(prefix)?;

    match kind {
        "text" if short_name == "action" => parse_action_value(value),
        "fact" => {
            let key_name = short_name.strip_prefix("key_")?;
            // Non-zero monotonic counter or `true` triggers a tap on pure-.plm rules.
            let active = value == "true" || value.parse::<f64>().is_ok_and(|n| n > 0.0);
            active.then(|| {
                parse_key_name(key_name).map(|key| ActionEvent::Key {
                    key,
                    action: KeyAction::Tap,
                })
            })?
        }
        _ => None,
    }
}

/// Parses a structured action string (`"<seq>:<action>:<key>"` or `"<action>:<key>"`,
/// including modifier combinations like `"tap:ctrl+t"` or `"tap:ctrl+shift+p"`).
#[must_use]
pub fn parse_action_value(value: &str) -> Option<ActionEvent> {
    let mut segs: Vec<&str> = value.trim().split(':').collect();
    if segs.len() == 3 {
        segs.remove(0);
    }
    let [action_str, key_spec] = segs.as_slice() else {
        return None;
    };
    let action = match *action_str {
        "press" => KeyAction::Press,
        "release" => KeyAction::Release,
        "tap" => KeyAction::Tap,
        _ => return None,
    };

    if key_spec.contains('+') && action == KeyAction::Tap {
        let parts: Vec<&str> = key_spec.split('+').collect();
        let (last, mods) = parts.split_last()?;
        let mut modifiers = Vec::with_capacity(mods.len());
        for m in mods {
            modifiers.push(parse_modifier_name(m)?);
        }
        let key = parse_key_name(last)?;
        return Some(ActionEvent::Shortcut { modifiers, key });
    }

    let key = parse_key_name(key_spec)?;
    Some(ActionEvent::Key { key, action })
}

fn parse_modifier_name(name: &str) -> Option<KeyCode> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "leftctrl" => Some(KeyCode::LeftCtrl),
        "shift" | "leftshift" => Some(KeyCode::LeftShift),
        "alt" | "leftalt" => Some(KeyCode::LeftAlt),
        "super" | "meta" | "logo" | "leftmeta" => Some(KeyCode::LeftMeta),
        _ => None,
    }
}

fn parse_key_name(name: &str) -> Option<KeyCode> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(num) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=24).contains(&num)
    {
        return Some(KeyCode::Function(num));
    }
    match lower.as_str() {
        "esc" | "escape" => Some(KeyCode::Esc),
        "brightness_down" | "bright_down" => Some(KeyCode::BrightnessDown),
        "brightness_up" | "bright_up" => Some(KeyCode::BrightnessUp),
        "kbd_illum_down" | "illum_down" => Some(KeyCode::KbdIllumDown),
        "kbd_illum_up" | "illum_up" => Some(KeyCode::KbdIllumUp),
        "mic_mute" | "micmute" => Some(KeyCode::RawEvdev(248)),
        "search" => Some(KeyCode::RawEvdev(217)),
        "prev" | "previous" | "previous_track" => Some(KeyCode::PreviousTrack),
        "play" | "pause" | "play_pause" => Some(KeyCode::PlayPause),
        "next" | "next_track" => Some(KeyCode::NextTrack),
        "mute" => Some(KeyCode::Mute),
        "vol_down" | "volume_down" => Some(KeyCode::VolumeDown),
        "vol_up" | "volume_up" => Some(KeyCode::VolumeUp),
        // Common Linux KEY_* codes for app-context Touch Bar shortcuts
        "tab" => Some(KeyCode::RawEvdev(15)),
        "enter" | "return" => Some(KeyCode::RawEvdev(28)),
        "space" => Some(KeyCode::RawEvdev(57)),
        "left" => Some(KeyCode::RawEvdev(105)),
        "right" => Some(KeyCode::RawEvdev(106)),
        "up" => Some(KeyCode::RawEvdev(103)),
        "down" => Some(KeyCode::RawEvdev(108)),
        "b" => Some(KeyCode::RawEvdev(48)),
        "c" => Some(KeyCode::RawEvdev(46)),
        "f" => Some(KeyCode::RawEvdev(33)),
        "l" => Some(KeyCode::RawEvdev(38)),
        "n" => Some(KeyCode::RawEvdev(49)),
        "p" => Some(KeyCode::RawEvdev(25)),
        "r" => Some(KeyCode::RawEvdev(19)),
        "s" => Some(KeyCode::RawEvdev(31)),
        "t" => Some(KeyCode::RawEvdev(20)),
        "w" => Some(KeyCode::RawEvdev(17)),
        _ => lower.parse::<u16>().ok().map(KeyCode::RawEvdev),
    }
}
