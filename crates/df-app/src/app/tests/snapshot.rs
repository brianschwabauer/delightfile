//! Offscreen screenshots (a dev tool, test-only): the real [`App::frame`] on a
//! headless wgpu device, fed scripted keys and pointer input, its frames read
//! back and written as PNGs. A way to look at the UI without a window, so it
//! never touches the desktop somebody is working at. delightvideo's
//! `snapshot.rs`, cut down to what this app needs: no paint callbacks, no
//! blur pass, no project.
//!
//! ```text
//! T=~/.cache/scratch/df-shots
//! TMPDIR=$T/tmp XDG_STATE_HOME=$T/state XDG_DATA_HOME=$T/data XDG_CONFIG_HOME=$T/config \
//!   DF_SNAPSHOT_DIR=$T/shots DF_SNAPSHOT_SCRIPT=$T/s.txt [DF_SNAPSHOT_ROOT=/some/folder] \
//!   cargo test -p df-app snapshot -- --ignored --nocapture
//! ```
//!
//! `TMPDIR` matters: the thumbnail cache lives under it (yazi's layout), and a
//! picture in the listing or the preview writes there. `XDG_CONFIG_HOME` is read:
//! a `delightfile.toml` in it is the way to try an opener without starting a real
//! program.
//!
//! Without `DF_SNAPSHOT_ROOT` the app opens on a seeded folder of its own
//! (folders, text, a picture made on the spot), removed afterwards.
//!
//! Script lines (points, not pixels; `#` comments):
//! `size W H` · `scale F` (pixels per point, default 2) · `frames N` ·
//! `wait MS` (frames while waiting, so workers deliver and motion settles) ·
//! `move X Y` · `click X Y` · `rclick X Y` · `dclick X Y` · `wheel DY` ·
//! `key CHORD` (the keymap's own spelling: `ctrl+p`, `shift+c`, `down`,
//! `enter`) · `type TEXT` · `cmd ID` (a command by its id, as the palette
//! runs it: `command-palette`, `theme-light`) · `preedit TEXT` (an input
//! method composing TEXT, its cursor at the end; an empty TEXT ends it) ·
//! `commit TEXT` (an input method committing TEXT) · `shot NAME`.
//!
//! `preedit` and `commit` go through [`App::ime`], as winit's `Ime` events
//! do, so any text can be given, `私は` included: `type` is limited to what a
//! key can type.

use std::path::{Path, PathBuf};

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
use egui_wgpu::wgpu;

use super::*;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

struct Driver {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    ctx: egui::Context,
    app: App,
    size: Vec2,
    ppp: f32,
    started: Instant,
    pointer: Pos2,
    events: Vec<Event>,
    out: PathBuf,
}

impl Driver {
    fn new(app: App, out: PathBuf) -> Driver {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .expect("a GPU adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a GPU device");
        let ctx = egui::Context::default();
        let renderer =
            egui_wgpu::Renderer::new(&device, FORMAT, egui_wgpu::RendererOptions::default());
        let mut app = app;
        // As `App::resumed` does, before the first frame.
        let style = crate::platform::style::read();
        app.nerd = crate::icons::install(&ctx, style.face.as_ref());
        app.snapshot_ctx = Some(ctx.clone());
        Driver {
            device,
            queue,
            renderer,
            ctx,
            app,
            size: Vec2::new(1400.0, 900.0),
            ppp: 2.0,
            started: Instant::now(),
            pointer: Pos2::new(700.0, 450.0),
            events: Vec::new(),
            out,
        }
    }

    /// One frame, as `App::redraw_inner` runs it: the workers drained first.
    fn frame(&mut self, save: Option<&str>) {
        self.app.poll_workers();
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.started.elapsed().as_secs_f64()),
            focused: true,
            events: std::mem::take(&mut self.events),
            ..Default::default()
        };
        self.ctx.set_pixels_per_point(self.ppp);
        let app = &mut self.app;
        let out = self.ctx.run_ui(raw, |ui| app.frame(ui));
        self.render(out, save);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(None);
        }
    }

    fn wait(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.frame(None);
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    fn pointer_to(&mut self, p: Pos2) {
        self.pointer = p;
        self.events.push(Event::PointerMoved(p));
    }

    fn button(&mut self, button: PointerButton, pressed: bool) {
        self.events.push(Event::PointerButton {
            pos: self.pointer,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }

    fn click(&mut self, p: Pos2, button: PointerButton, times: usize) {
        self.pointer_to(p);
        self.frames(1);
        for _ in 0..times {
            self.button(button, true);
            self.frames(1);
            self.button(button, false);
            self.frames(1);
        }
        self.frames(2);
    }

    fn press(&mut self, chord: Chord, text: Option<String>) {
        self.app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Some(chord),
            text,
        }));
        self.frames(2);
    }

    /// Render the frame; with `save`, read it back and write a PNG.
    fn render(&mut self, out: egui::FullOutput, save: Option<&str>) {
        let ppp = out.pixels_per_point;
        let [w, h] = [
            (self.size.x * ppp).round() as u32,
            (self.size.y * ppp).round() as u32,
        ];
        let primitives = self.ctx.tessellate(out.shapes, ppp);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [w, h],
            pixels_per_point: ppp,
        };
        for (id, delta) in &out.textures_delta.set {
            self.renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let user = self.renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &primitives,
            &screen,
        );
        {
            // The window's clear colour is the palette's base (`Gfx::new`).
            let base = self.app.palette.base;
            let to_linear = |c: u8| f64::from(c) / 255.0;
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("snapshot"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: to_linear(base.r()),
                                g: to_linear(base.g()),
                                b: to_linear(base.b()),
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &primitives, &screen);
        }
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
        let Some(name) = save else {
            self.queue
                .submit(user.into_iter().chain([encoder.finish()]));
            return;
        };
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot-read"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue
            .submit(user.into_iter().chain([encoder.finish()]));
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map the readback"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("readback");
        let data = slice.get_mapped_range();
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let line = &data[(y * row) as usize..(y * row + w * 4) as usize];
            // Opaque: the window has no see-through parts to show.
            for px in line.as_chunks::<4>().0 {
                pixels.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        drop(data);
        buffer.unmap();
        let image = image::RgbaImage::from_raw(w, h, pixels).expect("a whole frame");
        let path = self.out.join(format!("{name}.png"));
        image.save(&path).expect("write the shot");
        println!("shot {}", path.display());
    }

    fn run(&mut self, script: &str) {
        for (number, line) in script.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
            let nums: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect();
            let at = || Pos2::new(nums[0], nums[1]);
            match verb {
                "size" => self.size = Vec2::new(nums[0], nums[1]),
                "scale" => self.ppp = nums[0],
                "frames" => self.frames(nums[0] as usize),
                "wait" => self.wait(nums[0] as u64),
                "move" => {
                    self.pointer_to(at());
                    self.frames(2);
                }
                "click" => self.click(at(), PointerButton::Primary, 1),
                "dclick" => self.click(at(), PointerButton::Primary, 2),
                "rclick" => self.click(at(), PointerButton::Secondary, 1),
                "wheel" => {
                    self.events.push(Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, nums[0]),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                    });
                    self.frames(2);
                }
                "key" => {
                    let chord = df_core::keymap::parse_chord(rest)
                        .unwrap_or_else(|e| panic!("line {}: `{rest}`: {e}", number + 1));
                    self.press(chord, None);
                }
                "type" => {
                    for c in rest.chars() {
                        let chord = Chord::from_char(c)
                            .unwrap_or_else(|| panic!("line {}: no key types {c:?}", number + 1));
                        self.press(chord, Some(c.to_string()));
                    }
                }
                "cmd" => {
                    let command = Command::from_id(rest)
                        .unwrap_or_else(|| panic!("line {}: no command `{rest}`", number + 1));
                    self.app.run(command, 10, Instant::now());
                    self.frames(2);
                }
                "preedit" => {
                    let cursor = (!rest.is_empty()).then_some((rest.len(), rest.len()));
                    self.app
                        .ime(&winit::event::Ime::Preedit(rest.to_string(), cursor));
                    self.frames(2);
                }
                "commit" => {
                    self.app.ime(&winit::event::Ime::Commit(rest.to_string()));
                    self.frames(2);
                }
                "shot" => {
                    // Two frames first, so a press this line made has painted.
                    self.frames(2);
                    self.frame(Some(rest));
                }
                other => panic!("line {}: unknown step `{other}`", number + 1),
            }
        }
    }
}

/// A folder worth looking at: a few folders, text of a few kinds, and a
/// picture, with sizes that vary.
fn seed(root: &Path) {
    for folder in ["Documents", "Music", "Pictures", "Projects", "Videos"] {
        std::fs::create_dir_all(root.join(folder)).expect("a seed folder");
    }
    std::fs::write(
        root.join("notes.md"),
        "# Notes\n\nA **markdown** file, with a list:\n\n- one\n- two\n- three\n",
    )
    .expect("seed");
    std::fs::write(
        root.join("main.rs"),
        "fn main() {\n    let greeting = \"hello\";\n    println!(\"{greeting}, world\");\n}\n",
    )
    .expect("seed");
    std::fs::write(root.join("todo.txt"), "buy milk\n".repeat(400)).expect("seed");
    std::fs::write(root.join("data.json"), "{\"a\": [1, 2, 3], \"b\": true}\n").expect("seed");
    let picture = image::RgbImage::from_fn(640, 400, |x, y| {
        image::Rgb([(x * 255 / 640) as u8, (y * 255 / 400) as u8, 160])
    });
    picture
        .save(root.join("gradient.png"))
        .expect("seed picture");
}

#[test]
#[ignore = "a dev tool: writes screenshots; see the module's docs"]
fn snapshot() {
    let out = PathBuf::from(std::env::var("DF_SNAPSHOT_DIR").expect("DF_SNAPSHOT_DIR"));
    let script =
        std::fs::read_to_string(std::env::var("DF_SNAPSHOT_SCRIPT").expect("DF_SNAPSHOT_SCRIPT"))
            .expect("read the script");
    std::fs::create_dir_all(&out).expect("make the shots folder");
    let scratch = std::env::temp_dir().join(format!("df-snapshot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let root = match std::env::var_os("DF_SNAPSHOT_ROOT") {
        Some(root) => PathBuf::from(root),
        None => {
            let root = scratch.join("files");
            seed(&root);
            root
        }
    };
    let state = scratch.join("state").join("state");
    // The openers above all: `key o` on the defaults starts a real editor on
    // the desktop somebody is working at.
    // A rule that failed to parse would leave them in place, so it stops here.
    let loaded = df_core::config::load();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let mut app = App::for_test(loaded.config, root, state);
    settle(app.tabs.active_mut(), &app.scanner);
    let mut driver = Driver::new(app, out);
    driver.frames(3);
    driver.run(&script);
    drop(driver);
    let _ = std::fs::remove_dir_all(&scratch);
}
