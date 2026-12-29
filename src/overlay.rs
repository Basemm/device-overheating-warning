use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use std::fs;
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    ImageFormat, ImageOrder, PropMode, StackMode, Visibility, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const BANNER_WIDTH: u16 = 560;
const TOP_MARGIN: i32 = 84;
const RIGHT_MARGIN: i32 = 16;
const HEADER_HEIGHT: usize = 44;
const ROW_HEIGHT: usize = 32;
const BASE_HEIGHT: usize = 88;
const BORDER_PX: usize = 3;
const STRIP_ROWS: usize = 32;

const BG_COLOR: [u8; 3] = [0x2B, 0x09, 0x0C];
const HEADER_COLOR: [u8; 3] = [0xB9, 0x1C, 0x1C];
const CLOSE_BG_COLOR: [u8; 3] = [0x7F, 0x1D, 0x1D];
const BORDER_COLOR: [u8; 3] = [0xEF, 0x44, 0x44];
const TITLE_COLOR: [u8; 3] = [0xFF, 0xFF, 0xFF];
const TEXT_COLOR: [u8; 3] = [0xFE, 0xE2, 0xE2];
const FOOTER_COLOR: [u8; 3] = [0xFC, 0xA5, 0xA5];

const CLOSE_BTN_SIZE: usize = 26;
const CLOSE_BTN_TOP: usize = (HEADER_HEIGHT - CLOSE_BTN_SIZE) / 2;
const CLOSE_BTN_RIGHT_PAD: usize = 10;

const FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSansBold.ttf",
];

#[derive(Debug, Clone, PartialEq)]
pub struct OverheatAlert {
    pub device: &'static str,
    pub temp_c: f32,
    pub target_c: f32,
}

#[derive(Debug, Clone, Copy)]
struct PixelFormat {
    depth: u8,
    bpp: u8,
    lsb_first: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

struct ActiveWindow {
    conn: RustConnection,
    window: Window,
    gc: u32,
    fmt: PixelFormat,
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

pub struct Overlay {
    active: Option<ActiveWindow>,
    font: Option<FontVec>,
    font_warned: bool,
}

impl Overlay {
    pub fn new() -> Self {
        let font = load_font();
        Self {
            active: None,
            font,
            font_warned: false,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn update(&mut self, alerts: &[OverheatAlert]) -> Result<(), String> {
        if alerts.is_empty() {
            self.hide();
            return Ok(());
        }

        if self.font.is_none() && !self.font_warned {
            eprintln!("warning: no system TTF font found; rendering banner without text");
            self.font_warned = true;
        }

        let height = (BASE_HEIGHT + alerts.len() * ROW_HEIGHT) as u16;
        let needs_create = self.active.is_none();
        if needs_create {
            let active = create_window(BANNER_WIDTH, height)?;
            self.active = Some(active);
        }

        let font_ref = self.font.as_ref();
        let active = self.active.as_mut().unwrap();
        if active.height != height {
            active.height = height;
            active
                .conn
                .configure_window(
                    active.window,
                    &ConfigureWindowAux::new().height(height as u32),
                )
                .map_err(|e| format!("configure_window: {e}"))?;
        }

        active.pixels = render_banner(
            active.width as usize,
            active.height as usize,
            active.fmt,
            font_ref,
            alerts,
        );
        upload_and_raise(active)
    }

    pub fn hide(&mut self) {
        if let Some(active) = self.active.take() {
            let _ = active.conn.destroy_window(active.window);
            let _ = active.conn.flush();
        }
    }

    pub fn pump_events(&mut self) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let mut needs_redraw = false;
        let mut close_clicked = false;
        while let Ok(Some(event)) = active.conn.poll_for_event() {
            match event {
                Event::Expose(ev) if ev.count == 0 => {
                    needs_redraw = true;
                }
                Event::VisibilityNotify(ev) if ev.state != Visibility::UNOBSCURED => {
                    needs_redraw = true;
                }
                Event::ButtonPress(ev)
                    if ev.detail == 1 && is_close_button(ev.event_x, ev.event_y, active.width) =>
                {
                    close_clicked = true;
                }
                _ => {}
            }
        }
        if close_clicked {
            return true;
        }
        if needs_redraw {
            let _ = upload_and_raise(active);
        }
        false
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.hide();
    }
}

fn load_font() -> Option<FontVec> {
    // shortcut: relies on standard system TTF fonts; embed a font if targeting minimal containers
    for path in FONT_CANDIDATES {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(font) = FontVec::try_from_vec(bytes) {
                return Some(font);
            }
        }
    }
    None
}

fn create_window(width: u16, height: u16) -> Result<ActiveWindow, String> {
    let (conn, screen_num) = x11rb::connect(None).map_err(|e| format!("X11 connect: {e}"))?;
    let setup = conn.setup();
    let screen = setup
        .roots
        .get(screen_num)
        .ok_or_else(|| "missing X11 screen".to_string())?;

    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == screen.root_visual)
        .ok_or_else(|| "missing root visual info".to_string())?;

    let bpp = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == screen.root_depth)
        .map(|f| f.bits_per_pixel)
        .unwrap_or(32);

    if bpp != 24 && bpp != 32 {
        return Err(format!("unsupported X11 bits_per_pixel: {bpp}"));
    }

    let fmt = PixelFormat {
        depth: screen.root_depth,
        bpp,
        lsb_first: setup.image_byte_order == ImageOrder::LSB_FIRST,
        red_mask: visual.red_mask,
        green_mask: visual.green_mask,
        blue_mask: visual.blue_mask,
    };

    let (mon_x, mon_y, mon_w) = primary_monitor_geometry(&conn, screen.root, screen.width_in_pixels);
    let (x, y) = banner_position(mon_x, mon_y, mon_w, width);

    let window = conn.generate_id().map_err(|e| format!("generate_id: {e}"))?;
    let gc = conn.generate_id().map_err(|e| format!("generate_id: {e}"))?;

    let win_aux = CreateWindowAux::new()
        .background_pixel(pack_rgb_u32(BG_COLOR, fmt))
        .override_redirect(1)
        .event_mask(EventMask::EXPOSURE | EventMask::VISIBILITY_CHANGE | EventMask::BUTTON_PRESS);

    conn.create_window(
        screen.root_depth,
        window,
        screen.root,
        x,
        y,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &win_aux,
    )
    .map_err(|e| format!("create_window: {e}"))?;

    conn.create_gc(gc, window, &CreateGCAux::new())
        .map_err(|e| format!("create_gc: {e}"))?;

    set_window_properties(&conn, window);

    conn.map_window(window)
        .map_err(|e| format!("map_window: {e}"))?;
    conn.flush().map_err(|e| format!("flush: {e}"))?;

    Ok(ActiveWindow {
        conn,
        window,
        gc,
        fmt,
        width,
        height,
        pixels: Vec::new(),
    })
}

fn set_window_properties(conn: &RustConnection, window: Window) {
    if let (Ok(wm_type_cookie), Ok(notif_cookie)) = (
        conn.intern_atom(false, b"_NET_WM_WINDOW_TYPE"),
        conn.intern_atom(false, b"_NET_WM_WINDOW_TYPE_NOTIFICATION"),
    ) {
        if let (Ok(wm_type), Ok(notif)) = (wm_type_cookie.reply(), notif_cookie.reply()) {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                window,
                wm_type.atom,
                AtomEnum::ATOM,
                &[notif.atom],
            );
        }
    }
    let _ = conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"device-overheating-warning\0DeviceOverheatingWarning\0",
    );
}

fn close_button_rect(width: usize) -> (usize, usize, usize, usize) {
    let x = width.saturating_sub(CLOSE_BTN_SIZE + CLOSE_BTN_RIGHT_PAD);
    (x, CLOSE_BTN_TOP, CLOSE_BTN_SIZE, CLOSE_BTN_SIZE)
}

fn is_close_button(x: i16, y: i16, width: u16) -> bool {
    let (bx, by, bw, bh) = close_button_rect(width as usize);
    let x = x as i32;
    let y = y as i32;
    x >= bx as i32 && x < (bx + bw) as i32 && y >= by as i32 && y < (by + bh) as i32
}

fn draw_close_button(buf: &mut [u8], width: usize, height: usize) {
    let (bx, by, bw, bh) = close_button_rect(width);
    fill_rect(buf, width, height, bx, by, bw, bh, CLOSE_BG_COLOR);

    let pad = 7.0_f32;
    let x0 = bx as f32 + pad;
    let y0 = by as f32 + pad;
    let x1 = (bx + bw) as f32 - pad;
    let y1 = (by + bh) as f32 - pad;
    for y in by..(by + bh).min(height) {
        for x in bx..(bx + bw).min(width) {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d1 = dist_to_segment(px, py, x0, y0, x1, y1);
            let d2 = dist_to_segment(px, py, x1, y0, x0, y1);
            let d = d1.min(d2);
            if d < 1.6 {
                let coverage = (1.6 - d).clamp(0.0, 1.0);
                let idx = (y * width + x) * 3;
                for c in 0..3 {
                    let bg = buf[idx + c] as f32;
                    let fg = TITLE_COLOR[c] as f32;
                    buf[idx + c] = (bg * (1.0 - coverage) + fg * coverage).round() as u8;
                }
            }
        }
    }
}

fn dist_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let t = ((px - x0) * dx + (py - y0) * dy) / len_sq;
    let t = t.clamp(0.0, 1.0);
    let cx = x0 + t * dx;
    let cy = y0 + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn banner_position(mon_x: i32, mon_y: i32, mon_w: u16, width: u16) -> (i16, i16) {
    let x = mon_x + (mon_w as i32 - width as i32 - RIGHT_MARGIN).max(0);
    let y = mon_y + TOP_MARGIN;
    (x as i16, y as i16)
}

fn primary_monitor_geometry(conn: &RustConnection, root: Window, fallback_w: u16) -> (i32, i32, u16) {
    let result = (|| -> Option<(i32, i32, u16)> {
        let resources = conn.randr_get_screen_resources_current(root).ok()?.reply().ok()?;
        let primary = conn.randr_get_output_primary(root).ok()?.reply().ok()?;
        let output = if primary.output != 0 {
            primary.output
        } else {
            *resources.outputs.first()?
        };
        let info = conn
            .randr_get_output_info(output, resources.config_timestamp)
            .ok()?
            .reply()
            .ok()?;
        if info.crtc == 0 {
            return None;
        }
        let crtc = conn
            .randr_get_crtc_info(info.crtc, resources.config_timestamp)
            .ok()?
            .reply()
            .ok()?;
        (crtc.width > 0).then_some((crtc.x as i32, crtc.y as i32, crtc.width))
    })();
    result.unwrap_or((0, 0, fallback_w))
}

fn upload_and_raise(active: &mut ActiveWindow) -> Result<(), String> {
    let bytes_per_px = (active.fmt.bpp / 8) as usize;
    let stride = active.width as usize * bytes_per_px;
    let total_h = active.height as usize;

    let mut y = 0usize;
    while y < total_h {
        let strip_h = STRIP_ROWS.min(total_h - y);
        let start = y * stride;
        let end = (y + strip_h) * stride;
        active
            .conn
            .put_image(
                ImageFormat::Z_PIXMAP,
                active.window,
                active.gc,
                active.width,
                strip_h as u16,
                0,
                y as i16,
                0,
                active.fmt.depth,
                &active.pixels[start..end],
            )
            .map_err(|e| format!("put_image: {e}"))?;
        y += strip_h;
    }

    active
        .conn
        .configure_window(
            active.window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )
        .map_err(|e| format!("raise window: {e}"))?;
    active.conn.flush().map_err(|e| format!("flush: {e}"))?;
    Ok(())
}

fn render_banner(
    width: usize,
    height: usize,
    fmt: PixelFormat,
    font: Option<&FontVec>,
    alerts: &[OverheatAlert],
) -> Vec<u8> {
    let mut rgb = vec![0u8; width * height * 3];

    fill_rect(&mut rgb, width, height, 0, 0, width, height, BG_COLOR);
    fill_rect(&mut rgb, width, height, 0, 0, width, HEADER_HEIGHT, HEADER_COLOR);
    draw_close_button(&mut rgb, width, height);

    // 3px outer border
    fill_rect(&mut rgb, width, height, 0, 0, width, BORDER_PX, BORDER_COLOR);
    fill_rect(
        &mut rgb,
        width,
        height,
        0,
        height.saturating_sub(BORDER_PX),
        width,
        BORDER_PX,
        BORDER_COLOR,
    );
    fill_rect(&mut rgb, width, height, 0, 0, BORDER_PX, height, BORDER_COLOR);
    fill_rect(
        &mut rgb,
        width,
        height,
        width.saturating_sub(BORDER_PX),
        0,
        BORDER_PX,
        height,
        BORDER_COLOR,
    );

    if let Some(font) = font {
        draw_text(
            &mut rgb,
            width,
            height,
            font,
            20.0,
            20.0,
            29.0,
            "OVERHEATING WARNING",
            TITLE_COLOR,
        );

        for (i, alert) in alerts.iter().enumerate() {
            let line = format!(
                "{}:  {:.1} C   (limit: {:.1} C)",
                alert.device, alert.temp_c, alert.target_c
            );
            let baseline_y = (HEADER_HEIGHT + 30 + i * ROW_HEIGHT) as f32;
            draw_text(
                &mut rgb,
                width,
                height,
                font,
                21.0,
                20.0,
                baseline_y,
                &line,
                TEXT_COLOR,
            );
        }

        let footer_y = height.saturating_sub(14) as f32;
        draw_text(
            &mut rgb,
            width,
            height,
            font,
            13.0,
            20.0,
            footer_y,
            "Click X to snooze, or cool down below target to clear.",
            FOOTER_COLOR,
        );
    }

    let bytes_per_px = (fmt.bpp / 8) as usize;
    let mut out = vec![0u8; width * height * bytes_per_px];
    for i in 0..(width * height) {
        let color = [rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]];
        pack_rgb(color, fmt, &mut out[i * bytes_per_px..(i + 1) * bytes_per_px]);
    }
    out
}

fn fill_rect(
    buf: &mut [u8],
    width: usize,
    height: usize,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
    color: [u8; 3],
) {
    let x_end = (rx + rw).min(width);
    let y_end = (ry + rh).min(height);
    for y in ry..y_end {
        for x in rx..x_end {
            let idx = (y * width + x) * 3;
            buf[idx..idx + 3].copy_from_slice(&color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    buf: &mut [u8],
    width: usize,
    height: usize,
    font: &FontVec,
    scale_px: f32,
    start_x: f32,
    baseline_y: f32,
    text: &str,
    color: [u8; 3],
) {
    let scaled = font.as_scaled(PxScale::from(scale_px));
    let mut pen_x = start_x;
    for ch in text.chars() {
        let glyph_id = scaled.glyph_id(ch);
        let glyph = glyph_id.with_scale_and_position(PxScale::from(scale_px), point(pen_x, baseline_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && (px as usize) < width && (py as usize) < height {
                    let idx = (py as usize * width + px as usize) * 3;
                    for c in 0..3 {
                        let bg = buf[idx + c] as f32;
                        let fg = color[c] as f32;
                        buf[idx + c] = (bg * (1.0 - coverage) + fg * coverage).round() as u8;
                    }
                }
            });
        }
        pen_x += scaled.h_advance(glyph_id);
    }
}

fn scale_channel(val: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    (((val as u32) * max_val + 127) / 255) << shift
}

fn pack_rgb_u32(rgb: [u8; 3], fmt: PixelFormat) -> u32 {
    scale_channel(rgb[0], fmt.red_mask)
        | scale_channel(rgb[1], fmt.green_mask)
        | scale_channel(rgb[2], fmt.blue_mask)
}

fn pack_rgb(rgb: [u8; 3], fmt: PixelFormat, dst: &mut [u8]) {
    let pixel = pack_rgb_u32(rgb, fmt);
    let bytes = if fmt.lsb_first {
        pixel.to_le_bytes()
    } else {
        pixel.to_be_bytes()
    };
    if dst.len() == 4 {
        dst.copy_from_slice(&bytes);
    } else if dst.len() == 3 {
        if fmt.lsb_first {
            dst.copy_from_slice(&bytes[..3]);
        } else {
            dst.copy_from_slice(&bytes[1..4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_rgb_for_little_endian_bgrx_and_24bpp() {
        let fmt32 = PixelFormat {
            depth: 24,
            bpp: 32,
            lsb_first: true,
            red_mask: 0x00FF_0000,
            green_mask: 0x0000_FF00,
            blue_mask: 0x0000_00FF,
        };
        let mut out4 = [0u8; 4];
        pack_rgb([0x11, 0x22, 0x33], fmt32, &mut out4);
        assert_eq!(out4, [0x33, 0x22, 0x11, 0x00]);

        let fmt24 = PixelFormat { bpp: 24, ..fmt32 };
        let mut out3 = [0u8; 3];
        pack_rgb([0xAA, 0xBB, 0xCC], fmt24, &mut out3);
        assert_eq!(out3, [0xCC, 0xBB, 0xAA]);
    }

    #[test]
    fn positions_banner_top_right_with_margins() {
        assert_eq!(banner_position(1920, 0, 3840, 560), (5184, 84));
        assert_eq!(banner_position(0, 0, 1920, 560), (1344, 84));
        assert_eq!(banner_position(0, 0, 400, 560), (0, 84));
    }

    #[test]
    fn close_button_hit_test() {
        let (bx, by, bw, bh) = close_button_rect(BANNER_WIDTH as usize);
        assert!(is_close_button(bx as i16, by as i16, BANNER_WIDTH));
        assert!(is_close_button(
            (bx + bw - 1) as i16,
            (by + bh - 1) as i16,
            BANNER_WIDTH
        ));
        assert!(!is_close_button((bx - 1) as i16, by as i16, BANNER_WIDTH));
        assert!(!is_close_button(bx as i16, (by + bh) as i16, BANNER_WIDTH));
    }
}
