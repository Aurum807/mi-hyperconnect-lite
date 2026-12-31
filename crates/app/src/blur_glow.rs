//! Real-time 2-pass separable GPU progressive Gaussian backdrop blur via `egui_glow`.
//!
//! Used behind floating Settings cards (`妙享桌面` / `发送文件`) and at the bottom
//! scroll edge so scrolled content dissolves optically instead of stopping at a
//! sharp horizontal edge or opaque color band.

use eframe::{
    egui_glow::{self, ShaderVersion},
    glow::{self, HasContext as _},
};
use std::sync::{Arc, Mutex};

const MAX_BLUR_SLOTS: usize = 2;

const VERT_SRC: &str = r#"
#if NEW_SHADER_INTERFACE
    in vec2 a_pos;
    out vec2 v_uv;
#else
    attribute vec2 a_pos;
    varying vec2 v_uv;
#endif

void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

const FRAG_SRC: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_tex;
uniform vec2 u_texel_dir;
uniform vec4 u_y_params;    // (src_top_pt, src_h_pt, ppp, is_pass2)
uniform vec4 u_blur_params; // (sharp_y_pt, full_y_pt, max_sigma_pt, strength)
uniform vec4 u_tint_params; // (ramp_tint, plateau_tint, edge_dissolve_y_pt, edge_dissolve_h_pt)
uniform vec3 u_tint_color;

#if NEW_SHADER_INTERFACE
    in vec2 v_uv;
    out vec4 f_color;
    #define FRAG_COLOR f_color
    #define SAMPLE2D texture
#else
    varying vec2 v_uv;
    #define FRAG_COLOR gl_FragColor
    #define SAMPLE2D texture2D
#endif

float eval_u(float y_pt) {
    float denom = u_blur_params.x - u_blur_params.y;
    if (abs(denom) <= 0.001) {
        return 0.0;
    }
    return clamp((u_blur_params.x - y_pt) / denom, 0.0, 1.0);
}

void main() {
    float y_pt = u_y_params.x + (1.0 - v_uv.y) * u_y_params.y;
    float u = eval_u(y_pt);
    float smooth_u = u * u * (3.0 - 2.0 * u);
    float blur_t = mix(u * u, smooth_u, 0.25);
    float strength = clamp(u_blur_params.w, 0.0, 1.0);
    float sigma_px = u_blur_params.z * u_y_params.z * strength * blur_t;

    vec2 uv_min = 0.5 * u_texel_dir;
    vec2 uv_max = vec2(1.0, 1.0) - uv_min;
    vec2 center_uv = clamp(v_uv, uv_min, uv_max);

    vec4 color;
    if (sigma_px < 0.25) {
        color = SAMPLE2D(u_tex, center_uv);
    } else {
        float inv_two_sigma2 = 0.5 / (sigma_px * sigma_px);
        float stride = max(1.0, (2.4 * sigma_px) / 36.0);
        vec4 acc = SAMPLE2D(u_tex, center_uv);
        float w_sum = 1.0;

        for (int k = 1; k <= 18; ++k) {
            float o1 = (2.0 * float(k) - 1.0) * stride;
            float o2 = (2.0 * float(k)) * stride;
            float w1 = exp(-(o1 * o1) * inv_two_sigma2);
            float w2 = exp(-(o2 * o2) * inv_two_sigma2);
            float w = w1 + w2;
            if (w < 0.0005) {
                break;
            }
            float offset = (o1 * w1 + o2 * w2) / w;
            vec2 delta = u_texel_dir * offset;
            acc += SAMPLE2D(u_tex, clamp(v_uv + delta, uv_min, uv_max)) * w;
            acc += SAMPLE2D(u_tex, clamp(v_uv - delta, uv_min, uv_max)) * w;
            w_sum += 2.0 * w;
        }
        color = acc / w_sum;
    }

    if (u_y_params.w > 0.5) {
        float denom = u_blur_params.x - u_blur_params.y;
        float tint = u_tint_params.x * strength * blur_t;
        float into_plateau = denom > 0.0
            ? (u_blur_params.y - y_pt)
            : (y_pt - u_blur_params.y);
        if (abs(denom) > 0.001 && into_plateau > 0.0) {
            float p = clamp(into_plateau / 14.0, 0.0, 1.0);
            float sp = p * p * (3.0 - 2.0 * p);
            tint = mix(tint, u_tint_params.y * strength, sp);
        }
        if (u_tint_params.w > 0.5) {
            float dist_from_edge = denom >= 0.0
                ? (y_pt - u_tint_params.z)
                : (u_tint_params.z - y_pt);
            float e = clamp(dist_from_edge / u_tint_params.w, 0.0, 1.0);
            float se = e * e * (3.0 - 2.0 * e);
            tint = mix(strength, tint, se);
        }
        vec3 rgb = mix(color.rgb, u_tint_color, clamp(tint, 0.0, 1.0));
        FRAG_COLOR = vec4(rgb, 1.0);
    } else {
        FRAG_COLOR = vec4(color.rgb, 1.0);
    }
}
"#;

#[derive(Clone, Copy, Debug)]
pub struct ProgressiveBlurParams {
    pub slot: usize,
    pub src_rect: egui::Rect,
    pub dst_rect: egui::Rect,
    pub sharp_y_pt: f32,
    pub full_y_pt: f32,
    pub max_sigma_pt: f32,
    pub strength: f32,
    pub ramp_tint: f32,
    pub plateau_tint: f32,
    pub edge_dissolve_y_pt: f32,
    pub edge_dissolve_h_pt: f32,
    pub tint_rgb: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BlurPixelRects {
    pub src_left: i32,
    pub src_bottom: i32,
    pub src_w: i32,
    pub src_h: i32,
    pub sc_left: i32,
    pub sc_bottom: i32,
    pub sc_w: i32,
    pub sc_h: i32,
    pub src_top_pt: f32,
    pub src_h_pt: f32,
}

#[cfg(test)]
fn eval_progressive_u(y_pt: f32, sharp_y_pt: f32, full_y_pt: f32) -> f32 {
    let denom = sharp_y_pt - full_y_pt;
    if denom.abs() <= 0.001 {
        return 0.0;
    }
    ((sharp_y_pt - y_pt) / denom).clamp(0.0, 1.0)
}

pub(crate) fn compute_blur_pixel_rects(
    src_rect: egui::Rect,
    dst_rect: egui::Rect,
    clip_rect: egui::Rect,
    pixels_per_point: f32,
    screen_size_px: [u32; 2],
) -> Option<BlurPixelRects> {
    if !pixels_per_point.is_finite()
        || pixels_per_point <= 0.0
        || screen_size_px[0] == 0
        || screen_size_px[1] == 0
        || !src_rect.is_positive()
        || !dst_rect.is_positive()
        || !clip_rect.is_positive()
    {
        return None;
    }
    let src_px =
        egui::epaint::ViewportInPixels::from_points(&src_rect, pixels_per_point, screen_size_px);
    let dst_px =
        egui::epaint::ViewportInPixels::from_points(&dst_rect, pixels_per_point, screen_size_px);
    let clip_px =
        egui::epaint::ViewportInPixels::from_points(&clip_rect, pixels_per_point, screen_size_px);

    let sc_left = dst_px.left_px.max(clip_px.left_px);
    let sc_right = (dst_px.left_px + dst_px.width_px).min(clip_px.left_px + clip_px.width_px);
    let sc_bottom = dst_px.from_bottom_px.max(clip_px.from_bottom_px);
    let sc_top =
        (dst_px.from_bottom_px + dst_px.height_px).min(clip_px.from_bottom_px + clip_px.height_px);
    let sc_w = sc_right - sc_left;
    let sc_h = sc_top - sc_bottom;
    if sc_w <= 0 || sc_h <= 0 {
        return None;
    }

    let screen_w = screen_size_px[0] as i32;
    let screen_h = screen_size_px[1] as i32;
    let src_left = src_px.left_px.min(sc_left).clamp(0, screen_w);
    let src_right = (src_px.left_px + src_px.width_px)
        .max(sc_right)
        .clamp(src_left, screen_w);
    let src_bottom = src_px.from_bottom_px.min(sc_bottom).clamp(0, screen_h);
    let src_top = (src_px.from_bottom_px + src_px.height_px)
        .max(sc_top)
        .clamp(src_bottom, screen_h);
    let src_w = src_right - src_left;
    let src_h = src_top - src_bottom;
    if src_w <= 0 || src_h <= 0 {
        return None;
    }

    let src_top_pt = (screen_h as f32 - src_top as f32) / pixels_per_point;
    let src_h_pt = src_h as f32 / pixels_per_point;

    Some(BlurPixelRects {
        src_left,
        src_bottom,
        src_w,
        src_h,
        sc_left,
        sc_bottom,
        sc_w,
        sc_h,
        src_top_pt,
        src_h_pt,
    })
}

struct BlurSlot {
    src_tex: glow::Texture,
    tmp_tex: glow::Texture,
    tmp_fbo: glow::Framebuffer,
    width: i32,
    height: i32,
}

struct ProgressiveBlurGl {
    program: glow::Program,
    vbo: glow::Buffer,
    vao: Option<glow::VertexArray>,
    a_pos_loc: u32,
    u_tex: Option<glow::UniformLocation>,
    u_texel_dir: Option<glow::UniformLocation>,
    u_y_params: Option<glow::UniformLocation>,
    u_blur_params: Option<glow::UniformLocation>,
    u_tint_params: Option<glow::UniformLocation>,
    u_tint_color: Option<glow::UniformLocation>,
    internal_format: i32,
    slots: [Option<BlurSlot>; MAX_BLUR_SLOTS],
    checked_first_draw_error: bool,
    failed_runtime: bool,
}

#[derive(Clone)]
pub struct ProgressiveBlurHandle(Arc<Mutex<Option<ProgressiveBlurGl>>>);

impl ProgressiveBlurHandle {
    pub fn new(gl: Option<&glow::Context>) -> Self {
        // SAFETY: `gl` is a valid active OpenGL context supplied by eframe on the UI thread.
        let state = gl.and_then(|gl| match unsafe { ProgressiveBlurGl::new(gl) } {
            Ok(inner) => Some(inner),
            Err(err) => {
                tracing::warn!("progressive blur GL init failed; falling back: {err}");
                None
            }
        });
        Self(Arc::new(Mutex::new(state)))
    }

    pub fn is_available(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|g| !g.failed_runtime)
    }

    pub fn paint(&self, painter: &egui::Painter, params: ProgressiveBlurParams) -> bool {
        if !self.is_available()
            || params.strength <= 0.005
            || !params.dst_rect.is_positive()
            || !params.src_rect.is_positive()
        {
            return false;
        }
        let handle = self.0.clone();
        let cb = egui_glow::CallbackFn::new(move |info, glow_painter| {
            let mut guard = handle.lock().unwrap_or_else(|e| e.into_inner());
            let Some(blur) = guard.as_mut() else {
                return;
            };
            if blur.failed_runtime {
                return;
            }
            let gl = glow_painter.gl();
            let restore_fbo = glow_painter.intermediate_fbo();
            // SAFETY: Runs inside eframe's glow paint callback with a valid active GL context.
            if let Err(err) = unsafe { blur.draw(gl, &info, restore_fbo, params) } {
                tracing::warn!("progressive blur draw failed; disabling GPU blur: {err}");
                blur.failed_runtime = true;
            }
        });
        painter.add(egui::PaintCallback {
            rect: params.dst_rect,
            callback: Arc::new(cb),
        });
        true
    }

    pub fn destroy(&self, gl: Option<&glow::Context>) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut blur) = guard.take()
            && let Some(gl) = gl
        {
            // SAFETY: Called during shutdown with the owning GL context still current.
            unsafe { blur.destroy(gl) };
        }
    }
}

impl ProgressiveBlurGl {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        if !supports_fbo(gl) {
            return Err("OpenGL framebuffer objects are not supported".into());
        }
        let shader_version = ShaderVersion::get(gl);
        let new_iface = shader_version.is_new_shader_interface() as i32;
        let version_decl = shader_version.version_declaration();

        let vert_src =
            format!("{version_decl}#define NEW_SHADER_INTERFACE {new_iface}\n{VERT_SRC}");
        let frag_src =
            format!("{version_decl}#define NEW_SHADER_INTERFACE {new_iface}\n{FRAG_SRC}");

        // SAFETY: GL context is active and vertex shader source is valid UTF-8.
        let vert = unsafe { compile_shader(gl, glow::VERTEX_SHADER, &vert_src)? };
        // SAFETY: GL context is active and fragment shader source is valid UTF-8.
        let frag = match unsafe { compile_shader(gl, glow::FRAGMENT_SHADER, &frag_src) } {
            Ok(s) => s,
            Err(err) => {
                // SAFETY: `vert` is a live shader owned by this function.
                unsafe { gl.delete_shader(vert) };
                return Err(err);
            }
        };

        // SAFETY: Both `vert` and `frag` are compiled shaders on the active GL context.
        let program = match unsafe { link_program(gl, vert, frag) } {
            Ok(p) => p,
            Err(err) => {
                // SAFETY: Cleans up both owned shaders on link failure.
                unsafe {
                    gl.delete_shader(vert);
                    gl.delete_shader(frag);
                }
                return Err(err);
            }
        };
        // SAFETY: Detaches and deletes shaders now linked into `program`.
        unsafe {
            gl.detach_shader(program, vert);
            gl.detach_shader(program, frag);
            gl.delete_shader(vert);
            gl.delete_shader(frag);
        }

        // SAFETY: Queries attribute location on the live linked `program`.
        let Some(a_pos_loc) = (unsafe { gl.get_attrib_location(program, "a_pos") }) else {
            // SAFETY: Deletes owned `program` before returning error.
            unsafe { gl.delete_program(program) };
            return Err("shader attribute `a_pos` not found".into());
        };

        // SAFETY: Queries uniform locations on the live linked `program`.
        let u_tex = unsafe { gl.get_uniform_location(program, "u_tex") };
        // SAFETY: Queries uniform location on the live linked `program`.
        let u_texel_dir = unsafe { gl.get_uniform_location(program, "u_texel_dir") };
        // SAFETY: Queries uniform location on the live linked `program`.
        let u_y_params = unsafe { gl.get_uniform_location(program, "u_y_params") };
        // SAFETY: Queries uniform location on the live linked `program`.
        let u_blur_params = unsafe { gl.get_uniform_location(program, "u_blur_params") };
        // SAFETY: Queries uniform location on the live linked `program`.
        let u_tint_params = unsafe { gl.get_uniform_location(program, "u_tint_params") };
        // SAFETY: Queries uniform location on the live linked `program`.
        let u_tint_color = unsafe { gl.get_uniform_location(program, "u_tint_color") };

        // SAFETY: Creates a new buffer object on the active GL context.
        let vbo = match unsafe { gl.create_buffer() } {
            Ok(b) => b,
            Err(err) => {
                // SAFETY: Deletes owned `program` on buffer allocation failure.
                unsafe { gl.delete_program(program) };
                return Err(err);
            }
        };
        let quad: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        let mut quad_bytes = [0u8; 32];
        for (i, v) in quad.into_iter().enumerate() {
            quad_bytes[i * 4..(i + 1) * 4].copy_from_slice(&v.to_ne_bytes());
        }
        // SAFETY: Uploads static quad vertex bytes to the newly created `vbo` and unbinds it.
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &quad_bytes, glow::STATIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }

        let has_vao = supports_vao(gl);
        let vao = if has_vao {
            // SAFETY: VAO support was checked on the active GL context.
            match unsafe { gl.create_vertex_array() } {
                Ok(vao) => {
                    // SAFETY: Configures vertex attribute layout for `vbo` on the new `vao`.
                    unsafe {
                        gl.bind_vertex_array(Some(vao));
                        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
                        gl.vertex_attrib_pointer_f32(a_pos_loc, 2, glow::FLOAT, false, 8, 0);
                        gl.enable_vertex_attrib_array(a_pos_loc);
                        gl.bind_vertex_array(None);
                        gl.bind_buffer(glow::ARRAY_BUFFER, None);
                    }
                    Some(vao)
                }
                Err(err) => {
                    tracing::warn!("create_vertex_array failed; using non-VAO path: {err}");
                    None
                }
            }
        } else {
            None
        };

        // Never use SRGB8_ALPHA8: egui_glow disables FRAMEBUFFER_SRGB and renders in gamma space.
        let internal_format = if shader_version == ShaderVersion::Es100 {
            glow::RGBA as i32
        } else {
            glow::RGBA8 as i32
        };

        tracing::info!(
            ?shader_version,
            has_vao = vao.is_some(),
            "real-time progressive blur shader initialized"
        );

        Ok(Self {
            program,
            vbo,
            vao,
            a_pos_loc,
            u_tex,
            u_texel_dir,
            u_y_params,
            u_blur_params,
            u_tint_params,
            u_tint_color,
            internal_format,
            slots: [None, None],
            checked_first_draw_error: false,
            failed_runtime: false,
        })
    }

    unsafe fn ensure_slot(
        &mut self,
        gl: &glow::Context,
        slot_idx: usize,
        width: i32,
        height: i32,
        restore_fbo: Option<glow::Framebuffer>,
    ) -> Result<&BlurSlot, String> {
        let needs_alloc = match self.slots[slot_idx].as_ref() {
            Some(s) => s.width != width || s.height != height,
            None => true,
        };
        if needs_alloc {
            if let Some(old) = self.slots[slot_idx].take() {
                // SAFETY: Releases owned framebuffer and textures for the resized slot.
                unsafe {
                    gl.delete_framebuffer(old.tmp_fbo);
                    gl.delete_texture(old.src_tex);
                    gl.delete_texture(old.tmp_tex);
                }
            }
            // SAFETY: Allocates RGBA source texture on the active GL context.
            let src_tex = unsafe { create_rgba_texture(gl, self.internal_format, width, height)? };
            // SAFETY: Allocates RGBA temporary blur texture on the active GL context.
            let tmp_tex =
                match unsafe { create_rgba_texture(gl, self.internal_format, width, height) } {
                    Ok(t) => t,
                    Err(err) => {
                        // SAFETY: Releases owned `src_tex` on failure.
                        unsafe { gl.delete_texture(src_tex) };
                        return Err(err);
                    }
                };
            // SAFETY: Creates a framebuffer object for the temporary blur pass.
            let tmp_fbo = match unsafe { gl.create_framebuffer() } {
                Ok(f) => f,
                Err(err) => {
                    // SAFETY: Releases owned textures on framebuffer allocation failure.
                    unsafe {
                        gl.delete_texture(src_tex);
                        gl.delete_texture(tmp_tex);
                    }
                    return Err(err);
                }
            };

            // SAFETY: Attaches `tmp_tex` to `tmp_fbo`, verifies completeness, and restores `restore_fbo`.
            let status = unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(tmp_fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(tmp_tex),
                    0,
                );
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                gl.bind_framebuffer(glow::FRAMEBUFFER, restore_fbo);
                status
            };
            if status != glow::FRAMEBUFFER_COMPLETE {
                // SAFETY: Releases owned incomplete framebuffer and textures.
                unsafe {
                    gl.delete_framebuffer(tmp_fbo);
                    gl.delete_texture(src_tex);
                    gl.delete_texture(tmp_tex);
                }
                return Err(format!("FRAMEBUFFER_INCOMPLETE (status=0x{status:X})"));
            }

            self.slots[slot_idx] = Some(BlurSlot {
                src_tex,
                tmp_tex,
                tmp_fbo,
                width,
                height,
            });
        }
        Ok(self.slots[slot_idx].as_ref().expect("slot just allocated"))
    }

    unsafe fn draw(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        restore_fbo: Option<glow::Framebuffer>,
        params: ProgressiveBlurParams,
    ) -> Result<(), String> {
        if params.slot >= MAX_BLUR_SLOTS {
            return Err(format!("invalid blur slot {}", params.slot));
        }
        let Some(rects) = compute_blur_pixel_rects(
            params.src_rect,
            params.dst_rect,
            info.clip_rect,
            info.pixels_per_point,
            info.screen_size_px,
        ) else {
            return Ok(());
        };

        let (src_tex, tmp_tex, tmp_fbo) = {
            // SAFETY: Active GL context and valid `slot_idx < MAX_BLUR_SLOTS` checked above.
            let slot = unsafe {
                self.ensure_slot(gl, params.slot, rects.src_w, rects.src_h, restore_fbo)?
            };
            (slot.src_tex, slot.tmp_tex, slot.tmp_fbo)
        };

        let program = self.program;
        let vbo = self.vbo;
        let vao = self.vao;
        let a_pos_loc = self.a_pos_loc;
        let u_tex = self.u_tex.as_ref();
        let u_texel_dir = self.u_texel_dir.as_ref();
        let u_y_params = self.u_y_params.as_ref();
        let u_blur_params = self.u_blur_params.as_ref();
        let u_tint_params = self.u_tint_params.as_ref();
        let u_tint_color = self.u_tint_color.as_ref();

        // SAFETY: Runs two-pass separable blur using valid owned GL handles and restores FBO state.
        unsafe {
            // Capture the already-rendered scroll region straight from the active framebuffer.
            gl.bind_framebuffer(glow::FRAMEBUFFER, restore_fbo);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(src_tex));
            gl.copy_tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                rects.src_left,
                rects.src_bottom,
                rects.src_w,
                rects.src_h,
            );

            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::BLEND);
            gl.color_mask(true, true, true, true);
            gl.use_program(Some(program));

            if let Some(vao) = vao {
                gl.bind_vertex_array(Some(vao));
            } else {
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
                gl.vertex_attrib_pointer_f32(a_pos_loc, 2, glow::FLOAT, false, 8, 0);
                gl.enable_vertex_attrib_array(a_pos_loc);
            }

            gl.uniform_1_i32(u_tex, 0);
            gl.uniform_4_f32(
                u_blur_params,
                params.sharp_y_pt,
                params.full_y_pt,
                params.max_sigma_pt,
                params.strength.clamp(0.0, 1.0),
            );
            gl.uniform_4_f32(
                u_tint_params,
                params.ramp_tint,
                params.plateau_tint,
                params.edge_dissolve_y_pt,
                params.edge_dissolve_h_pt,
            );
            gl.uniform_3_f32(
                u_tint_color,
                params.tint_rgb[0],
                params.tint_rgb[1],
                params.tint_rgb[2],
            );

            // Pass 1: Horizontal progressive Gaussian blur into tmp_fbo.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(tmp_fbo));
            gl.disable(glow::SCISSOR_TEST);
            gl.viewport(0, 0, rects.src_w, rects.src_h);
            gl.bind_texture(glow::TEXTURE_2D, Some(src_tex));
            gl.uniform_2_f32(u_texel_dir, 1.0 / rects.src_w as f32, 0.0);
            gl.uniform_4_f32(
                u_y_params,
                rects.src_top_pt,
                rects.src_h_pt,
                info.pixels_per_point,
                0.0,
            );
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            // Pass 2: Vertical progressive Gaussian blur + frost composite back onto screen.
            gl.bind_framebuffer(glow::FRAMEBUFFER, restore_fbo);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(rects.sc_left, rects.sc_bottom, rects.sc_w, rects.sc_h);
            gl.viewport(rects.src_left, rects.src_bottom, rects.src_w, rects.src_h);
            gl.bind_texture(glow::TEXTURE_2D, Some(tmp_tex));
            gl.uniform_2_f32(u_texel_dir, 0.0, 1.0 / rects.src_h as f32);
            gl.uniform_4_f32(
                u_y_params,
                rects.src_top_pt,
                rects.src_h_pt,
                info.pixels_per_point,
                1.0,
            );
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            // Cleanly unbind our state before returning to egui_glow.
            gl.bind_texture(glow::TEXTURE_2D, None);
            if vao.is_some() {
                gl.bind_vertex_array(None);
            } else {
                gl.disable_vertex_attrib_array(a_pos_loc);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
            gl.use_program(None);
        }

        if !self.checked_first_draw_error {
            self.checked_first_draw_error = true;
            // SAFETY: Queries sticky error flag on the active GL context.
            let err = unsafe { gl.get_error() };
            if err != glow::NO_ERROR {
                return Err(format!("OpenGL error during first blur draw: 0x{err:X}"));
            }
        }
        Ok(())
    }

    unsafe fn destroy(&mut self, gl: &glow::Context) {
        for slot in self.slots.iter_mut() {
            if let Some(s) = slot.take() {
                // SAFETY: Releases owned framebuffer and textures during shutdown.
                unsafe {
                    gl.delete_framebuffer(s.tmp_fbo);
                    gl.delete_texture(s.src_tex);
                    gl.delete_texture(s.tmp_tex);
                }
            }
        }
        if let Some(vao) = self.vao.take() {
            // SAFETY: Releases owned vertex array during shutdown.
            unsafe { gl.delete_vertex_array(vao) };
        }
        // SAFETY: Releases owned vertex buffer and shader program during shutdown.
        unsafe {
            gl.delete_buffer(self.vbo);
            gl.delete_program(self.program);
        }
    }
}

unsafe fn create_rgba_texture(
    gl: &glow::Context,
    internal_format: i32,
    width: i32,
    height: i32,
) -> Result<glow::Texture, String> {
    // SAFETY: Creates a texture object on the caller-supplied active GL context.
    let tex = unsafe { gl.create_texture()? };
    // SAFETY: Configures sampling parameters and uninitialized RGBA storage for `tex`.
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            internal_format,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);
    }
    Ok(tex)
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    source: &str,
) -> Result<glow::Shader, String> {
    // SAFETY: Creates a shader object on the active GL context.
    let shader = unsafe { gl.create_shader(shader_type)? };
    // SAFETY: Sets UTF-8 GLSL source and compiles `shader`.
    unsafe {
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
    }
    // SAFETY: Queries compile status of the live `shader`.
    if unsafe { gl.get_shader_compile_status(shader) } {
        Ok(shader)
    } else {
        // SAFETY: Reads info log from failed `shader` before deleting it.
        let log = unsafe { gl.get_shader_info_log(shader) };
        // SAFETY: Deletes owned `shader` on compile failure.
        unsafe { gl.delete_shader(shader) };
        Err(format!("shader compile error: {log}"))
    }
}

unsafe fn link_program(
    gl: &glow::Context,
    vert: glow::Shader,
    frag: glow::Shader,
) -> Result<glow::Program, String> {
    // SAFETY: Creates a program object on the active GL context.
    let program = unsafe { gl.create_program()? };
    // SAFETY: Attaches compiled shaders and links `program`.
    unsafe {
        gl.attach_shader(program, vert);
        gl.attach_shader(program, frag);
        gl.link_program(program);
    }
    // SAFETY: Queries link status of the live `program`.
    if unsafe { gl.get_program_link_status(program) } {
        Ok(program)
    } else {
        // SAFETY: Reads info log from failed `program` before deleting it.
        let log = unsafe { gl.get_program_info_log(program) };
        // SAFETY: Deletes owned `program` on link failure.
        unsafe { gl.delete_program(program) };
        Err(format!("program link error: {log}"))
    }
}

fn supports_fbo(gl: &glow::Context) -> bool {
    let ver = gl.version();
    if ver.is_embedded {
        ver.major >= 2
    } else if ver.major >= 3 {
        true
    } else {
        let exts = gl.supported_extensions();
        exts.contains("ARB_framebuffer_object")
            || exts.contains("GL_ARB_framebuffer_object")
            || exts.contains("EXT_framebuffer_object")
            || exts.contains("GL_EXT_framebuffer_object")
    }
}

fn supports_vao(gl: &glow::Context) -> bool {
    const WEBGL_PREFIX: &str = "WebGL ";
    const OPENGL_ES_PREFIX: &str = "OpenGL ES ";

    // SAFETY: Reads the static GL version string from the active GL context.
    let version_string = unsafe { gl.get_parameter_string(glow::VERSION) };
    if let Some(pos) = version_string.rfind(WEBGL_PREFIX) {
        let version_str = &version_string[pos + WEBGL_PREFIX.len()..];
        if version_str.contains("1.0") {
            let exts = gl.supported_extensions();
            exts.contains("OES_vertex_array_object") || exts.contains("GL_OES_vertex_array_object")
        } else {
            true
        }
    } else if version_string.contains(OPENGL_ES_PREFIX) {
        if version_string.contains("2.0") {
            let exts = gl.supported_extensions();
            exts.contains("OES_vertex_array_object") || exts.contains("GL_OES_vertex_array_object")
        } else {
            true
        }
    } else if version_string.starts_with('2') {
        let exts = gl.supported_extensions();
        exts.contains("ARB_vertex_array_object") || exts.contains("GL_ARB_vertex_array_object")
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, Vec2};

    #[test]
    fn compute_blur_pixel_rects_handles_hidpi_and_clipping() {
        for ppp in [1.0_f32, 1.5, 2.0] {
            let screen = [(448.0 * ppp).round() as u32, (888.0 * ppp).round() as u32];
            let scroll_clip = Rect::from_min_size(Pos2::new(20.0, 150.0), Vec2::new(408.0, 560.0));
            let dst = Rect::from_min_size(Pos2::new(20.0, 150.0), Vec2::new(408.0, 74.0));
            let src = Rect::from_min_size(Pos2::new(20.0, 150.0), Vec2::new(408.0, 92.0));

            let r = compute_blur_pixel_rects(src, dst, scroll_clip, ppp, screen).unwrap();
            assert_eq!(r.sc_left, (20.0 * ppp).round() as i32);
            assert_eq!(r.sc_w, (408.0 * ppp).round() as i32);
            assert_eq!(r.sc_h, (74.0 * ppp).round() as i32);
            assert!(r.src_h >= r.sc_h);
            assert!(r.src_w >= r.sc_w);
            assert!((r.src_top_pt - 150.0).abs() <= 1.0 / ppp + 1e-4);
            assert!((r.src_h_pt - 92.0).abs() <= 1.0 / ppp + 1e-4);
        }

        // Slide animation clipping: dst partially clipped on the left.
        let screen = [448, 888];
        let clip = Rect::from_min_size(Pos2::new(20.0, 150.0), Vec2::new(408.0, 560.0));
        let dst = Rect::from_min_size(Pos2::new(-80.0, 150.0), Vec2::new(408.0, 74.0));
        let src = Rect::from_min_size(Pos2::new(20.0, 150.0), Vec2::new(308.0, 92.0));
        let r = compute_blur_pixel_rects(src, dst, clip, 1.0, screen).unwrap();
        assert_eq!(r.sc_left, 20);
        assert_eq!(r.sc_w, 308);
        assert_eq!(r.src_left, 20);
        assert_eq!(r.src_w, 308);

        // Zero-area or disjoint clip returns None.
        let disjoint_dst = Rect::from_min_size(Pos2::new(500.0, 150.0), Vec2::new(100.0, 74.0));
        assert!(compute_blur_pixel_rects(src, disjoint_dst, clip, 1.0, screen).is_none());
        assert!(compute_blur_pixel_rects(src, dst, clip, 0.0, screen).is_none());
        assert!(compute_blur_pixel_rects(src, dst, clip, 1.0, [0, 888]).is_none());
    }

    #[test]
    fn eval_progressive_u_is_monotonic_for_top_and_bottom() {
        // Top ramp: sharp at 224pt, full blur at 196pt (behind card).
        assert_eq!(eval_progressive_u(230.0, 224.0, 196.0), 0.0);
        assert_eq!(eval_progressive_u(224.0, 224.0, 196.0), 0.0);
        let mid_top = eval_progressive_u(210.0, 224.0, 196.0);
        assert!((mid_top - 0.5).abs() < 1e-5);
        assert_eq!(eval_progressive_u(196.0, 224.0, 196.0), 1.0);
        assert_eq!(eval_progressive_u(150.0, 224.0, 196.0), 1.0);

        // Bottom ramp: sharp at 694pt, full blur at 710pt (scroll bottom).
        assert_eq!(eval_progressive_u(680.0, 694.0, 710.0), 0.0);
        assert_eq!(eval_progressive_u(694.0, 694.0, 710.0), 0.0);
        let mid_bot = eval_progressive_u(702.0, 694.0, 710.0);
        assert!((mid_bot - 0.5).abs() < 1e-5);
        assert_eq!(eval_progressive_u(710.0, 694.0, 710.0), 1.0);
        assert_eq!(eval_progressive_u(730.0, 694.0, 710.0), 1.0);

        // Degenerate zero-height ramp yields 0.0 safely.
        assert_eq!(eval_progressive_u(200.0, 200.0, 200.0), 0.0);
    }

    #[test]
    fn directional_plateau_and_edge_dissolve_are_symmetric() {
        let eval_tint = |y: f32,
                         sharp_y: f32,
                         full_y: f32,
                         edge_y: f32,
                         edge_h: f32,
                         ramp_tint: f32,
                         plateau_tint: f32| {
            let denom = sharp_y - full_y;
            let u = eval_progressive_u(y, sharp_y, full_y);
            let smooth_u = u * u * (3.0 - 2.0 * u);
            let blur_t = (u * u) * 0.75 + smooth_u * 0.25;
            let mut tint = ramp_tint * blur_t;
            let into_plateau = if denom > 0.0 { full_y - y } else { y - full_y };
            if denom.abs() > 0.001 && into_plateau > 0.0 {
                let p = (into_plateau / 14.0).clamp(0.0, 1.0);
                let sp = p * p * (3.0 - 2.0 * p);
                tint = tint + (plateau_tint - tint) * sp;
            }
            if edge_h > 0.5 {
                let dist = if denom >= 0.0 { y - edge_y } else { edge_y - y };
                let e = (dist / edge_h).clamp(0.0, 1.0);
                let se = e * e * (3.0 - 2.0 * e);
                tint = 1.0 + (tint - 1.0) * se;
            }
            tint
        };

        // Top blur: sharp at 224, full at 196, edge at 150 (h=10).
        assert_eq!(eval_tint(224.0, 224.0, 196.0, 150.0, 10.0, 0.14, 0.36), 0.0);
        assert!((eval_tint(150.0, 224.0, 196.0, 150.0, 10.0, 0.14, 0.36) - 1.0).abs() < 1e-5);
        let top_plateau = eval_tint(175.0, 224.0, 196.0, 150.0, 10.0, 0.14, 0.36);

        // Bottom blur mirror: sharp at 600, full at 628, edge at 674 (h=10).
        assert_eq!(eval_tint(600.0, 600.0, 628.0, 674.0, 10.0, 0.14, 0.36), 0.0);
        assert!((eval_tint(674.0, 600.0, 628.0, 674.0, 10.0, 0.14, 0.36) - 1.0).abs() < 1e-5);
        let bot_plateau = eval_tint(649.0, 600.0, 628.0, 674.0, 10.0, 0.14, 0.36);

        assert!((top_plateau - bot_plateau).abs() < 1e-5);
        assert!((bot_plateau - 0.36).abs() < 1e-5);

        // Perceptual progressive curve increases smoothly without a mid-ramp cliff.
        let eval_blur_t = |u: f32| {
            let su = u * u * (3.0 - 2.0 * u);
            (u * u) * 0.75 + su * 0.25
        };
        assert!(eval_blur_t(0.2) > 0.04);
        assert!((eval_blur_t(0.4) - 0.208).abs() < 0.015);
        assert!((eval_blur_t(0.6) - 0.432).abs() < 0.015);
        assert!((eval_blur_t(1.0) - 1.0).abs() < 1e-5);
    }
}
