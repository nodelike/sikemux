use std::ffi::c_void;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC,
    GetMonitorInfoW, InvalidateRect, LineTo, MonitorFromWindow, MoveToEx, Polygon, ReleaseDC,
    RoundRect, ScreenToClient, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_MEDIUM, FW_NORMAL,
    FW_SEMIBOLD, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallWindowProcW, CreateWindowExW, DialogBoxIndirectParamW, EndDialog,
    GetClientRect, GetDlgCtrlID, GetDlgItem, GetForegroundWindow, GetParent, GetWindowLongPtrW,
    LoadCursorW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, BN_CLICKED, BS_OWNERDRAW, DC_HASDEFID, DLGTEMPLATE, DM_GETDEFID, DM_SETDEFID,
    DWLP_MSGRESULT, GWLP_USERDATA, GWLP_WNDPROC, HMENU, HTCAPTION, HWND_TOPMOST, IDCANCEL,
    IDC_ARROW, IDC_HAND, IDNO, IDYES, SWP_SHOWWINDOW, WM_CLOSE, WM_COMMAND, WM_DRAWITEM,
    WM_ERASEBKGND, WM_INITDIALOG, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_SETFOCUS, WNDPROC, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

use crate::descriptor::wide;

/// Aura Noir palette matching `app/src/ui/dialog.rs` and `themes/curated.json`.
const SURFACE_OVERLAY: u32 = rgb(0x12, 0x12, 0x14);
const SURFACE_SUNKEN: u32 = rgb(0x06, 0x06, 0x07);
const BORDER: u32 = rgb(0x1e, 0x1e, 0x21);
const BORDER_STRONG: u32 = rgb(0x33, 0x33, 0x36);
const TILE_BG: u32 = rgb(0x26, 0x21, 0x35);
const TILE_BORDER: u32 = rgb(0x3b, 0x30, 0x58);
const TEXT_PRIMARY: u32 = rgb(0xe7, 0xe5, 0xef);
const TEXT_SECONDARY: u32 = rgb(0x8b, 0x88, 0x98);
const TEXT_MUTED: u32 = rgb(0x73, 0x6f, 0x80);
const ACCENT: u32 = rgb(0xa2, 0x77, 0xff);
const ACCENT_HOVER: u32 = rgb(0xb2, 0x8e, 0xff);
const ACCENT_PRESSED: u32 = rgb(0x8f, 0x62, 0xf0);
const ON_ACCENT: u32 = rgb(0x06, 0x06, 0x07);
const BTN_BG: u32 = rgb(0x15, 0x15, 0x17);
const BTN_HOVER: u32 = rgb(0x23, 0x23, 0x2a);
const BTN_PRESSED: u32 = rgb(0x2a, 0x2a, 0x33);
const BTN_BORDER: u32 = rgb(0x2e, 0x2e, 0x37);

const DIALOG_WIDTH: i32 = 440;
const STATIC_MSG_ID: usize = 0xFFFF;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// What the High-integrity core shows the person in its own Aura Noir modal dialog.
pub struct Prompt<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub secret: Option<&'a str>,
    pub question: &'a str,
    pub yes: &'a str,
    pub no: &'a str,
}

#[repr(C, align(4))]
struct DialogTemplate {
    header: DLGTEMPLATE,
    menu: u16,
    class: u16,
    title: [u16; 8],
}

struct OwnedPrompt {
    title: Vec<u16>,
    body: Vec<u16>,
    secret: Option<Vec<u16>>,
    question: Vec<u16>,
    yes: Vec<u16>,
    no: Vec<u16>,
    summary: Vec<u16>,
}

struct Layout {
    width: i32,
    height: i32,
    header_bottom: i32,
    tile: RECT,
    title: RECT,
    close: RECT,
    body: RECT,
    secret_box: Option<RECT>,
    secret_text: Option<RECT>,
    question: RECT,
    footer_top: i32,
    esc_key: RECT,
    esc_label: RECT,
    no_btn: RECT,
    yes_btn: RECT,
}

struct DialogState {
    prompt: OwnedPrompt,
    dpi: u32,
    default_id: i32,
    close_hovered: bool,
    close_pressed: bool,
    tracking_mouse: bool,
    font_title: HFONT,
    font_body: HFONT,
    font_secondary: HFONT,
    font_mono: HFONT,
    font_button: HFONT,
    font_button_bold: HFONT,
    font_hint: HFONT,
    layout: Layout,
}

impl Drop for DialogState {
    fn drop(&mut self) {
        for font in [
            self.font_title,
            self.font_body,
            self.font_secondary,
            self.font_mono,
            self.font_button,
            self.font_button_bold,
            self.font_hint,
        ] {
            if !font.is_null() {
                // SAFETY: each font handle was created by CreateFontW and owned by DialogState.
                unsafe { DeleteObject(font as HGDIOBJ) };
            }
        }
    }
}

struct ButtonState {
    orig_proc: WNDPROC,
    hovered: bool,
    tracking: bool,
}

/// Asks the person a yes or no question in a dark Aura Noir dialog owned by this process. At
/// High, the person's other programs can neither type into it nor press its buttons. No is the
/// default, and the call waits until they answer.
pub fn confirm(prompt: &Prompt<'_>) -> io::Result<bool> {
    let summary = format!("{}\n\n{}", prompt.body, prompt.question);
    let mut owned = Some(OwnedPrompt {
        title: wide(prompt.title),
        body: wide(prompt.body),
        secret: prompt.secret.map(wide),
        question: wide(prompt.question),
        yes: wide(prompt.yes),
        no: wide(prompt.no),
        summary: wide(&summary),
    });

    let template = DialogTemplate {
        header: DLGTEMPLATE {
            style: WS_POPUP | WS_CLIPCHILDREN,
            dwExtendedStyle: WS_EX_TOPMOST,
            cdit: 0,
            x: 0,
            y: 0,
            cx: 220,
            cy: 90,
        },
        menu: 0,
        class: 0,
        title: [
            b'S' as u16,
            b'i' as u16,
            b'k' as u16,
            b'e' as u16,
            b'm' as u16,
            b'u' as u16,
            b'x' as u16,
            0,
        ],
    };

    let init_ptr = &mut owned as *mut Option<OwnedPrompt> as LPARAM;
    // SAFETY: `template` is 4-byte aligned and valid for the full modal lifetime; `init_ptr`
    // lives on this stack frame until `DialogBoxIndirectParamW` returns.
    let pressed = unsafe {
        DialogBoxIndirectParamW(
            null_mut(),
            &template.header,
            null_mut(),
            Some(dialog_proc),
            init_ptr,
        )
    };
    if pressed < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pressed == IDYES as isize)
}

fn scale(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

fn make_font(px: i32, weight: u32, face: &str, dpi: u32) -> HFONT {
    let face_w = wide(face);
    let height = -scale(px, dpi);
    // SAFETY: `face_w` is nul-terminated and copied by GDI during CreateFontW.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face_w.as_ptr(),
        )
    }
}

fn measure_wrapped(hdc: *mut c_void, font: HFONT, text: &[u16], width: i32) -> i32 {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: 0,
    };
    // SAFETY: `hdc` and `font` are valid GDI handles; `text` is nul-terminated UTF-16.
    unsafe {
        let prev = SelectObject(hdc, font as HGDIOBJ);
        DrawTextW(
            hdc,
            text.as_ptr(),
            -1,
            &mut rc,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(hdc, prev);
    }
    rc.bottom - rc.top
}

fn measure_single_width(hdc: *mut c_void, font: HFONT, text: &[u16]) -> i32 {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `hdc` and `font` are valid GDI handles; `text` is nul-terminated UTF-16.
    unsafe {
        let prev = SelectObject(hdc, font as HGDIOBJ);
        DrawTextW(
            hdc,
            text.as_ptr(),
            -1,
            &mut rc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, prev);
    }
    rc.right - rc.left
}

fn build_state(hwnd: HWND, prompt: OwnedPrompt) -> DialogState {
    // SAFETY: `hwnd` is a valid dialog window handle during WM_INITDIALOG.
    let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if raw_dpi == 0 { 96 } else { raw_dpi };

    let font_title = make_font(15, FW_SEMIBOLD, "Segoe UI", dpi);
    let font_body = make_font(14, FW_NORMAL, "Segoe UI", dpi);
    let font_secondary = make_font(13, FW_NORMAL, "Segoe UI", dpi);
    let font_mono = make_font(13, FW_NORMAL, "Consolas", dpi);
    let font_button = make_font(13, FW_MEDIUM, "Segoe UI", dpi);
    let font_button_bold = make_font(13, FW_SEMIBOLD, "Segoe UI", dpi);
    let font_hint = make_font(11, FW_NORMAL, "Segoe UI", dpi);

    let width = scale(DIALOG_WIDTH, dpi);
    let pad_x = scale(20, dpi);
    let pad_top = scale(18, dpi);
    let tile_size = scale(28, dpi);
    let tile_gap = scale(12, dpi);
    let close_size = scale(26, dpi);
    let inset_left = pad_x + tile_size + tile_gap;
    let text_width = width - inset_left - pad_x;

    // SAFETY: GetDC/ReleaseDC paired on valid `hwnd`.
    let hdc = unsafe { GetDC(hwnd) };
    let body_h = measure_wrapped(hdc, font_body, &prompt.body, text_width);
    let secret_pad_x = scale(12, dpi);
    let secret_pad_y = scale(10, dpi);
    let secret_h = prompt
        .secret
        .as_ref()
        .map(|sec| measure_wrapped(hdc, font_mono, sec, (text_width - secret_pad_x * 2).max(1)));
    let question_h = measure_wrapped(hdc, font_secondary, &prompt.question, text_width);

    let btn_pad_x = scale(16, dpi);
    let btn_min_w = scale(76, dpi);
    let no_w = (measure_single_width(hdc, font_button, &prompt.no) + btn_pad_x * 2).max(btn_min_w);
    let yes_w =
        (measure_single_width(hdc, font_button_bold, &prompt.yes) + btn_pad_x * 2).max(btn_min_w);
    let esc_text = wide("Esc");
    let esc_w = measure_single_width(hdc, font_hint, &esc_text) + scale(12, dpi);
    let esc_hint = wide("to cancel");
    let esc_hint_w = measure_single_width(hdc, font_hint, &esc_hint);
    // SAFETY: `hdc` was obtained from GetDC(hwnd) above and is released once.
    unsafe { ReleaseDC(hwnd, hdc) };

    let tile = RECT {
        left: pad_x,
        top: pad_top,
        right: pad_x + tile_size,
        bottom: pad_top + tile_size,
    };
    let close = RECT {
        left: width - scale(14, dpi) - close_size,
        top: scale(14, dpi),
        right: width - scale(14, dpi),
        bottom: scale(14, dpi) + close_size,
    };
    let title = RECT {
        left: inset_left,
        top: pad_top,
        right: close.left - scale(8, dpi),
        bottom: pad_top + tile_size,
    };
    let header_bottom = tile.bottom + scale(6, dpi);

    let body_top = tile.bottom + scale(8, dpi);
    let body = RECT {
        left: inset_left,
        top: body_top,
        right: width - pad_x,
        bottom: body_top + body_h,
    };

    let (secret_box, secret_text, after_body) = match secret_h {
        Some(sh) => {
            let box_top = body.bottom + scale(12, dpi);
            let box_bottom = box_top + sh + secret_pad_y * 2;
            let sb = RECT {
                left: inset_left,
                top: box_top,
                right: width - pad_x,
                bottom: box_bottom,
            };
            let st = RECT {
                left: sb.left + secret_pad_x,
                top: sb.top + secret_pad_y,
                right: sb.right - secret_pad_x,
                bottom: sb.bottom - secret_pad_y,
            };
            (Some(sb), Some(st), box_bottom)
        }
        None => (None, None, body.bottom),
    };

    let question_top = after_body + scale(10, dpi);
    let question = RECT {
        left: inset_left,
        top: question_top,
        right: width - pad_x,
        bottom: question_top + question_h,
    };

    let footer_top = question.bottom + scale(20, dpi);
    let footer_h = scale(56, dpi);
    let height = footer_top + footer_h;

    let btn_h = scale(32, dpi);
    let btn_gap = scale(8, dpi);
    let btn_top = footer_top + (footer_h - btn_h) / 2;
    let btn_right = width - scale(16, dpi);
    let yes_btn = RECT {
        left: btn_right - yes_w,
        top: btn_top,
        right: btn_right,
        bottom: btn_top + btn_h,
    };
    let no_btn = RECT {
        left: yes_btn.left - btn_gap - no_w,
        top: btn_top,
        right: yes_btn.left - btn_gap,
        bottom: btn_top + btn_h,
    };

    let esc_h = scale(20, dpi);
    let esc_top = footer_top + (footer_h - esc_h) / 2;
    let esc_key = RECT {
        left: scale(16, dpi),
        top: esc_top,
        right: scale(16, dpi) + esc_w,
        bottom: esc_top + esc_h,
    };
    let esc_label = RECT {
        left: esc_key.right + scale(6, dpi),
        top: esc_top,
        right: (esc_key.right + scale(6, dpi) + esc_hint_w).min(no_btn.left - scale(8, dpi)),
        bottom: esc_top + esc_h,
    };

    let layout = Layout {
        width,
        height,
        header_bottom,
        tile,
        title,
        close,
        body,
        secret_box,
        secret_text,
        question,
        footer_top,
        esc_key,
        esc_label,
        no_btn,
        yes_btn,
    };

    DialogState {
        prompt,
        dpi,
        default_id: IDNO,
        close_hovered: false,
        close_pressed: false,
        tracking_mouse: false,
        font_title,
        font_body,
        font_secondary,
        font_mono,
        font_button,
        font_button_bold,
        font_hint,
        layout,
    }
}

fn apply_dwm_chrome(hwnd: HWND) {
    let dark: i32 = 1;
    let round: i32 = DWMWCP_ROUND;
    let border: u32 = BORDER;
    // SAFETY: pointers refer to stack variables with exact matching sizes; unsupported attributes
    // on older Windows versions simply return an error HRESULT which we ignore.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&round as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&border as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

fn center_and_show(hwnd: HWND, width: i32, height: i32) {
    // SAFETY: Win32 monitor/window positioning calls with valid structs.
    unsafe {
        let anchor = GetForegroundWindow();
        let monitor = MonitorFromWindow(
            if anchor.is_null() { hwnd } else { anchor },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let work = if GetMonitorInfoW(monitor, &mut info) != 0 {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 800,
            }
        };
        let x = work.left + ((work.right - work.left) - width) / 2;
        let y = work.top + ((work.bottom - work.top) - height) / 2;
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_SHOWWINDOW);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
}

fn create_button(hwnd: HWND, id: i32, label: &[u16], rc: RECT) -> HWND {
    let class = wide("BUTTON");
    // SAFETY: `hwnd` is a valid parent dialog; `class` and `label` are nul-terminated UTF-16.
    let btn = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            label.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | (BS_OWNERDRAW as u32),
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            hwnd,
            id as usize as HMENU,
            null_mut(),
            null(),
        )
    };
    if !btn.is_null() {
        // SAFETY: replace button WNDPROC with `button_proc`, storing original proc in GWLP_USERDATA.
        unsafe {
            let prev = SetWindowLongPtrW(btn, GWLP_WNDPROC, button_proc as *const () as isize);
            let orig_proc: WNDPROC = std::mem::transmute::<isize, WNDPROC>(prev);
            let state = Box::new(ButtonState {
                orig_proc,
                hovered: false,
                tracking: false,
            });
            SetWindowLongPtrW(btn, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
    }
    btn
}

fn pt_in_rect(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn paint_shield_tile(hdc: *mut c_void, rc: RECT, dpi: u32) {
    let r = scale(6, dpi);
    // SAFETY: GDI brush/pen objects are selected, used, restored, and deleted cleanly.
    unsafe {
        let brush = CreateSolidBrush(TILE_BG);
        let pen = CreatePen(PS_SOLID, 1, TILE_BORDER);
        let prev_b = SelectObject(hdc, brush as HGDIOBJ);
        let prev_p = SelectObject(hdc, pen as HGDIOBJ);
        RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r * 2, r * 2);
        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        DeleteObject(brush as HGDIOBJ);
        DeleteObject(pen as HGDIOBJ);

        let cx = (rc.left + rc.right) / 2;
        let cy = (rc.top + rc.bottom) / 2;
        let w = scale(6, dpi);
        let top = cy - scale(7, dpi);
        let mid = cy - scale(4, dpi);
        let bend = cy + scale(1, dpi);
        let bot = cy + scale(7, dpi);
        let pts = [
            POINT { x: cx, y: top },
            POINT { x: cx + w, y: mid },
            POINT { x: cx + w, y: bend },
            POINT { x: cx, y: bot },
            POINT { x: cx - w, y: bend },
            POINT { x: cx - w, y: mid },
        ];
        let shield_pen = CreatePen(PS_SOLID, scale(2, dpi).max(1), ACCENT);
        let shield_fill = CreateSolidBrush(TILE_BG);
        let pb = SelectObject(hdc, shield_fill as HGDIOBJ);
        let pp = SelectObject(hdc, shield_pen as HGDIOBJ);
        Polygon(hdc, pts.as_ptr(), pts.len() as i32);
        SelectObject(hdc, pb);
        SelectObject(hdc, pp);
        DeleteObject(shield_fill as HGDIOBJ);
        DeleteObject(shield_pen as HGDIOBJ);
    }
}

fn paint_close_button(hdc: *mut c_void, rc: RECT, hovered: bool, pressed: bool, dpi: u32) {
    // SAFETY: GDI primitives paired with SelectObject/DeleteObject.
    unsafe {
        if hovered || pressed {
            let bg = if pressed { BTN_PRESSED } else { BTN_HOVER };
            let r = scale(5, dpi);
            let brush = CreateSolidBrush(bg);
            let pen = CreatePen(PS_SOLID, 1, bg);
            let pb = SelectObject(hdc, brush as HGDIOBJ);
            let pp = SelectObject(hdc, pen as HGDIOBJ);
            RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r * 2, r * 2);
            SelectObject(hdc, pb);
            SelectObject(hdc, pp);
            DeleteObject(brush as HGDIOBJ);
            DeleteObject(pen as HGDIOBJ);
        }
        let cx = (rc.left + rc.right) / 2;
        let cy = (rc.top + rc.bottom) / 2;
        let arm = scale(4, dpi);
        let color = if hovered || pressed {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        let pen = CreatePen(PS_SOLID, scale(1, dpi).max(1), color);
        let pp = SelectObject(hdc, pen as HGDIOBJ);
        MoveToEx(hdc, cx - arm, cy - arm, null_mut());
        LineTo(hdc, cx + arm + 1, cy + arm + 1);
        MoveToEx(hdc, cx + arm, cy - arm, null_mut());
        LineTo(hdc, cx - arm - 1, cy + arm + 1);
        SelectObject(hdc, pp);
        DeleteObject(pen as HGDIOBJ);
    }
}

fn paint_dialog(hwnd: HWND, state: &DialogState) {
    // SAFETY: double-buffered GDI paint on a valid dialog `hwnd` during WM_PAINT; every created
    // GDI handle is restored and deleted before EndPaint.
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_null() {
            return;
        }

        let mut client: RECT = zeroed();
        GetClientRect(hwnd, &mut client);
        let w = (client.right - client.left).max(1);
        let h = (client.bottom - client.top).max(1);

        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

        let bg_brush = CreateSolidBrush(SURFACE_OVERLAY);
        FillRect(mem, &client, bg_brush);
        DeleteObject(bg_brush as HGDIOBJ);

        let footer_rc = RECT {
            left: 0,
            top: state.layout.footer_top,
            right: w,
            bottom: h,
        };
        let footer_brush = CreateSolidBrush(SURFACE_SUNKEN);
        FillRect(mem, &footer_rc, footer_brush);
        DeleteObject(footer_brush as HGDIOBJ);

        let hairline = CreatePen(PS_SOLID, 1, BORDER);
        let old_pen = SelectObject(mem, hairline as HGDIOBJ);
        MoveToEx(mem, 0, state.layout.footer_top, null_mut());
        LineTo(mem, w, state.layout.footer_top);
        // Subtle 1px inner border for Windows 10 where DWMWA_BORDER_COLOR is unavailable.
        MoveToEx(mem, 0, 0, null_mut());
        LineTo(mem, w - 1, 0);
        LineTo(mem, w - 1, h - 1);
        LineTo(mem, 0, h - 1);
        LineTo(mem, 0, 0);
        SelectObject(mem, old_pen);
        DeleteObject(hairline as HGDIOBJ);

        paint_shield_tile(mem, state.layout.tile, state.dpi);
        paint_close_button(
            mem,
            state.layout.close,
            state.close_hovered,
            state.close_pressed,
            state.dpi,
        );

        SetBkMode(mem, TRANSPARENT as i32);

        let prev_font = SelectObject(mem, state.font_title as HGDIOBJ);
        SetTextColor(mem, TEXT_PRIMARY);
        let mut title_rc = state.layout.title;
        DrawTextW(
            mem,
            state.prompt.title.as_ptr(),
            -1,
            &mut title_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SelectObject(mem, state.font_body as HGDIOBJ);
        SetTextColor(mem, TEXT_PRIMARY);
        let mut body_rc = state.layout.body;
        DrawTextW(
            mem,
            state.prompt.body.as_ptr(),
            -1,
            &mut body_rc,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        if let (Some(sb), Some(mut st), Some(secret)) = (
            state.layout.secret_box,
            state.layout.secret_text,
            state.prompt.secret.as_ref(),
        ) {
            let r = scale(6, state.dpi);
            let box_brush = CreateSolidBrush(SURFACE_SUNKEN);
            let box_pen = CreatePen(PS_SOLID, 1, BORDER);
            let pb = SelectObject(mem, box_brush as HGDIOBJ);
            let pp = SelectObject(mem, box_pen as HGDIOBJ);
            RoundRect(mem, sb.left, sb.top, sb.right, sb.bottom, r * 2, r * 2);
            SelectObject(mem, pb);
            SelectObject(mem, pp);
            DeleteObject(box_brush as HGDIOBJ);
            DeleteObject(box_pen as HGDIOBJ);

            SelectObject(mem, state.font_mono as HGDIOBJ);
            SetTextColor(mem, TEXT_PRIMARY);
            DrawTextW(
                mem,
                secret.as_ptr(),
                -1,
                &mut st,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }

        SelectObject(mem, state.font_secondary as HGDIOBJ);
        SetTextColor(mem, TEXT_SECONDARY);
        let mut q_rc = state.layout.question;
        DrawTextW(
            mem,
            state.prompt.question.as_ptr(),
            -1,
            &mut q_rc,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        // Footer Esc hint matching `app/src/ui/dialog.rs::escape`.
        let esc_r = scale(4, state.dpi);
        let esc_brush = CreateSolidBrush(SURFACE_OVERLAY);
        let esc_pen = CreatePen(PS_SOLID, 1, BORDER);
        let pb = SelectObject(mem, esc_brush as HGDIOBJ);
        let pp = SelectObject(mem, esc_pen as HGDIOBJ);
        let ek = state.layout.esc_key;
        RoundRect(
            mem,
            ek.left,
            ek.top,
            ek.right,
            ek.bottom,
            esc_r * 2,
            esc_r * 2,
        );
        SelectObject(mem, pb);
        SelectObject(mem, pp);
        DeleteObject(esc_brush as HGDIOBJ);
        DeleteObject(esc_pen as HGDIOBJ);

        SelectObject(mem, state.font_hint as HGDIOBJ);
        SetTextColor(mem, TEXT_MUTED);
        let esc_word = wide("Esc");
        let mut esc_rc = state.layout.esc_key;
        DrawTextW(
            mem,
            esc_word.as_ptr(),
            -1,
            &mut esc_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if state.layout.esc_label.right > state.layout.esc_label.left {
            let cancel_word = wide("to cancel");
            let mut label_rc = state.layout.esc_label;
            DrawTextW(
                mem,
                cancel_word.as_ptr(),
                -1,
                &mut label_rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        SelectObject(mem, prev_font);

        BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
    }
}

fn paint_button(dis: &DRAWITEMSTRUCT, state: &DialogState) {
    let is_yes = dis.CtlID == IDYES as u32;
    let pressed = (dis.itemState & ODS_SELECTED) != 0;
    let focused = (dis.itemState & ODS_FOCUS) != 0;
    // SAFETY: button's GWLP_USERDATA holds our `ButtonState` created in `create_button`.
    let hovered = unsafe {
        let ptr = GetWindowLongPtrW(dis.hwndItem, GWLP_USERDATA) as *const ButtonState;
        !ptr.is_null() && (*ptr).hovered
    };

    let (fill, border, text_color, font, label) = if is_yes {
        let fill = if pressed {
            ACCENT_PRESSED
        } else if hovered {
            ACCENT_HOVER
        } else {
            ACCENT
        };
        let border = if focused { TEXT_PRIMARY } else { fill };
        (
            fill,
            border,
            ON_ACCENT,
            state.font_button_bold,
            &state.prompt.yes,
        )
    } else {
        let fill = if pressed {
            BTN_PRESSED
        } else if hovered {
            BTN_HOVER
        } else {
            BTN_BG
        };
        let border = if focused {
            ACCENT
        } else if hovered {
            BORDER_STRONG
        } else {
            BTN_BORDER
        };
        (
            fill,
            border,
            TEXT_PRIMARY,
            state.font_button,
            &state.prompt.no,
        )
    };

    let rc = dis.rcItem;
    let r = scale(6, state.dpi);
    // SAFETY: `dis.hDC` is valid for the duration of WM_DRAWITEM; all GDI handles are freed.
    unsafe {
        let ground = CreateSolidBrush(SURFACE_SUNKEN);
        FillRect(dis.hDC, &rc, ground);
        DeleteObject(ground as HGDIOBJ);

        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, border);
        let pb = SelectObject(dis.hDC, brush as HGDIOBJ);
        let pp = SelectObject(dis.hDC, pen as HGDIOBJ);
        RoundRect(dis.hDC, rc.left, rc.top, rc.right, rc.bottom, r * 2, r * 2);
        SelectObject(dis.hDC, pb);
        SelectObject(dis.hDC, pp);
        DeleteObject(brush as HGDIOBJ);
        DeleteObject(pen as HGDIOBJ);

        SetBkMode(dis.hDC, TRANSPARENT as i32);
        SetTextColor(dis.hDC, text_color);
        let pf = SelectObject(dis.hDC, font as HGDIOBJ);
        let mut text_rc = rc;
        DrawTextW(
            dis.hDC,
            label.as_ptr(),
            -1,
            &mut text_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dis.hDC, pf);
    }
}

fn state_mut(hwnd: HWND) -> Option<&'static mut DialogState> {
    // SAFETY: GWLP_USERDATA holds either null or our boxed DialogState on the dialog thread until
    // WM_NCDESTROY frees it.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
        if ptr.is_null() {
            None
        } else {
            Some(&mut *ptr)
        }
    }
}

fn set_msg_result(hwnd: HWND, value: isize) -> isize {
    // SAFETY: `hwnd` is a valid dialog handle inside `dialog_proc`.
    unsafe { SetWindowLongPtrW(hwnd, DWLP_MSGRESULT as i32, value) };
    1
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Win32 dispatches messages serially on the dialog thread to a valid button `hwnd`;
    // GWLP_USERDATA stores our boxed ButtonState from `create_button` until WM_NCDESTROY.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ButtonState;
        if ptr.is_null() {
            return 0;
        }
        let orig = (*ptr).orig_proc;
        match msg {
            WM_MOUSEMOVE => {
                let state = &mut *ptr;
                if !state.hovered {
                    state.hovered = true;
                    InvalidateRect(hwnd, null(), 0);
                }
                if !state.tracking {
                    state.tracking = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
            }
            WM_MOUSELEAVE => {
                let state = &mut *ptr;
                state.hovered = false;
                state.tracking = false;
                InvalidateRect(hwnd, null(), 0);
            }
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            WM_ERASEBKGND => return 1,
            WM_SETFOCUS => {
                let parent = GetParent(hwnd);
                let id = GetDlgCtrlID(hwnd);
                if !parent.is_null() && (id == IDNO || id == IDYES) {
                    SendMessageW(parent, DM_SETDEFID, id as WPARAM, 0);
                }
                InvalidateRect(hwnd, null(), 0);
            }
            WM_KILLFOCUS => {
                InvalidateRect(hwnd, null(), 0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                return CallWindowProcW(orig, hwnd, msg, wparam, lparam);
            }
            _ => {}
        }
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: Win32 invokes `dialog_proc` serially on the modal dialog thread with a valid `hwnd`;
    // `lparam` on WM_INITDIALOG points to `confirm`'s stack `Option<OwnedPrompt>`, and
    // GWLP_USERDATA owns `DialogState` until WM_NCDESTROY.
    unsafe {
        match msg {
            WM_INITDIALOG => {
                let slot = lparam as *mut Option<OwnedPrompt>;
                let Some(prompt) = (if slot.is_null() { None } else { (*slot).take() }) else {
                    EndDialog(hwnd, IDNO as isize);
                    return 0;
                };

                let title = wide("Sikemux");
                SetWindowTextW(hwnd, title.as_ptr());
                apply_dwm_chrome(hwnd);

                let state = Box::new(build_state(hwnd, prompt));
                let static_class = wide("STATIC");
                CreateWindowExW(
                    0,
                    static_class.as_ptr(),
                    state.prompt.summary.as_ptr(),
                    WS_CHILD,
                    0,
                    0,
                    0,
                    0,
                    hwnd,
                    STATIC_MSG_ID as HMENU,
                    null_mut(),
                    null(),
                );
                let no_btn = create_button(hwnd, IDNO, &state.prompt.no, state.layout.no_btn);
                let _yes_btn = create_button(hwnd, IDYES, &state.prompt.yes, state.layout.yes_btn);

                let width = state.layout.width;
                let height = state.layout.height;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
                center_and_show(hwnd, width, height);
                if !no_btn.is_null() {
                    SetFocus(no_btn);
                }
                0
            }
            DM_GETDEFID => {
                let def = state_mut(hwnd).map(|s| s.default_id).unwrap_or(IDNO);
                set_msg_result(hwnd, ((DC_HASDEFID as isize) << 16) | (def as isize))
            }
            DM_SETDEFID => {
                if let Some(state) = state_mut(hwnd) {
                    let id = (wparam & 0xFFFF) as i32;
                    if id == IDNO || id == IDYES {
                        state.default_id = id;
                        for btn_id in [IDNO, IDYES] {
                            let child = GetDlgItem(hwnd, btn_id);
                            if !child.is_null() {
                                InvalidateRect(child, null(), 0);
                            }
                        }
                    }
                }
                set_msg_result(hwnd, 1)
            }
            WM_ERASEBKGND => set_msg_result(hwnd, 1),
            WM_PAINT => {
                if let Some(state) = state_mut(hwnd) {
                    paint_dialog(hwnd, state);
                }
                1
            }
            WM_DRAWITEM => {
                if let Some(state) = state_mut(hwnd) {
                    let dis = lparam as *const DRAWITEMSTRUCT;
                    if !dis.is_null() {
                        paint_button(&*dis, state);
                    }
                }
                1
            }
            WM_NCHITTEST => {
                if let Some(state) = state_mut(hwnd) {
                    let mut pt = POINT {
                        x: (lparam & 0xFFFF) as i16 as i32,
                        y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
                    };
                    ScreenToClient(hwnd, &mut pt);
                    if pt.y >= 0
                        && pt.y < state.layout.header_bottom
                        && !pt_in_rect(state.layout.close, pt.x, pt.y)
                    {
                        return set_msg_result(hwnd, HTCAPTION as isize);
                    }
                }
                0
            }
            WM_MOUSEMOVE => {
                if let Some(state) = state_mut(hwnd) {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let over = pt_in_rect(state.layout.close, x, y);
                    if over != state.close_hovered {
                        state.close_hovered = over;
                        InvalidateRect(hwnd, &state.layout.close, 0);
                    }
                    if !state.tracking_mouse {
                        state.tracking_mouse = true;
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut tme);
                    }
                }
                0
            }
            WM_MOUSELEAVE => {
                if let Some(state) = state_mut(hwnd) {
                    state.tracking_mouse = false;
                    if state.close_hovered || state.close_pressed {
                        state.close_hovered = false;
                        state.close_pressed = false;
                        InvalidateRect(hwnd, &state.layout.close, 0);
                    }
                }
                0
            }
            WM_SETCURSOR => {
                if let Some(state) = state_mut(hwnd) {
                    if state.close_hovered {
                        SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                        return set_msg_result(hwnd, 1);
                    }
                    SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                }
                0
            }
            WM_LBUTTONDOWN => {
                if let Some(state) = state_mut(hwnd) {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    if pt_in_rect(state.layout.close, x, y) {
                        state.close_pressed = true;
                        InvalidateRect(hwnd, &state.layout.close, 0);
                        return 1;
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                if let Some(state) = state_mut(hwnd) {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let clicked = state.close_pressed && pt_in_rect(state.layout.close, x, y);
                    state.close_pressed = false;
                    InvalidateRect(hwnd, &state.layout.close, 0);
                    if clicked {
                        EndDialog(hwnd, IDNO as isize);
                        return 1;
                    }
                }
                0
            }
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as i32;
                let notify = ((wparam >> 16) & 0xFFFF) as u32;
                if notify == BN_CLICKED {
                    match id {
                        IDYES => {
                            EndDialog(hwnd, IDYES as isize);
                            return 1;
                        }
                        IDNO | IDCANCEL => {
                            EndDialog(hwnd, IDNO as isize);
                            return 1;
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_CLOSE => {
                EndDialog(hwnd, IDNO as isize);
                1
            }
            WM_NCDESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
                0
            }
            _ => 0,
        }
    }
}
