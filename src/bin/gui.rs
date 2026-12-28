#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 剪映导出补丁 · 原生 Win32 自绘 GUI。
//!
//! 不依赖任何第三方 GUI 框架：窗口、按钮、卡片、日志全部用 GDI 双缓冲绘制，
//! 标题栏跟随当前主题，窗口使用圆角（系统支持时）。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    HWND, LPARAM, LRESULT, RECT, SIZE, SYSTEMTIME, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GetStockObject,
    GetTextExtentPoint32W, IntersectClipRect, InvalidateRect, RestoreDC, RoundRect,
    SaveDC, SelectObject, SetBkMode, SetTextColor, TextOutW, UpdateWindow, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD,
    HDC, HFONT, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, DrawIconEx, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, KillTimer, LoadCursorW,
    LoadIconW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, GWLP_USERDATA, IDC_ARROW, IDI_APPLICATION,
    MSG, SPI_GETWORKAREA, SW_SHOW, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_PAINT, WM_SETTINGCHANGE, WM_SIZE, WM_THEMECHANGED, WM_TIMER, WNDCLASSEXW,
    WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW,
    CS_HREDRAW, CS_VREDRAW, MB_ICONERROR, MB_OK, MINMAXINFO,
};

use jianying_export_patch::error::Error;
use jianying_export_patch::i18n::{tr, Lang};
use jianying_export_patch::notice::{self, NoticePatchState};
use jianying_export_patch::runtime::{self, RuntimeReport, StatusReport};
use jianying_export_patch::update::{self, UpdateOutcome};

const CLASS_NAME: &str = "JianyingExportPatchGuiWindow";
const WM_APP_JOB: u32 = WM_APP + 1;
const WM_APP_LOG: u32 = WM_APP + 2;
const WM_APP_STATUS: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 675;
const TIMER_STATUS: usize = 1;
const PATCH_WAIT: Duration = Duration::from_secs(8);
const LOG_LIMIT: usize = 300;

// ---------------------------------------------------------------------------
// 颜色与字体
// ---------------------------------------------------------------------------

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// 两套配色共用同一套版式。深色沿用墨色 / 纸白 / 琥珀；
// 浅色换成暖纸底、墨字与更深的琥珀焦点；主按钮统一白底 + 琥珀描边。
struct Palette {
    bg: u32,
    border: u32,
    text: u32,
    soft: u32,
    muted: u32,
    dim: u32,
    accent: u32,
    success: u32,
    success_fg: u32,
    warn: u32,
    warn_fg: u32,
    danger: u32,
    danger_fg: u32,
    button_pressed: u32,
    disabled_bg: u32,
    disabled_fg: u32,
    log_bg: u32,
    log_info: u32,
    log_sep: u32,
    hover_fill: u32,
    scroll_thumb: u32,
    primary: u32,
    primary_hover: u32,
    primary_pressed: u32,
    primary_ink: u32,
}

const DARK_PALETTE: Palette = Palette {
    bg: rgb(14, 16, 20),
    border: rgb(40, 44, 52),
    text: rgb(243, 239, 230),
    soft: rgb(213, 208, 198),
    muted: rgb(158, 157, 151),
    dim: rgb(105, 107, 108),
    accent: rgb(240, 163, 58),
    success: rgb(121, 196, 154),
    success_fg: rgb(134, 207, 166),
    warn: rgb(225, 181, 86),
    warn_fg: rgb(236, 197, 112),
    danger: rgb(224, 104, 94),
    danger_fg: rgb(239, 132, 121),
    button_pressed: rgb(28, 32, 39),
    disabled_bg: rgb(24, 27, 33),
    disabled_fg: rgb(82, 86, 94),
    log_bg: rgb(22, 25, 31),
    log_info: rgb(198, 198, 194),
    log_sep: rgb(34, 38, 45),
    hover_fill: rgb(31, 35, 42),
    scroll_thumb: rgb(76, 81, 90),
    primary: rgb(255, 255, 255),
    primary_hover: rgb(248, 246, 240),
    primary_pressed: rgb(228, 224, 214),
    primary_ink: rgb(20, 20, 20),
};

const LIGHT_PALETTE: Palette = Palette {
    bg: rgb(244, 241, 234),
    border: rgb(214, 206, 191),
    text: rgb(30, 29, 26),
    soft: rgb(71, 68, 61),
    muted: rgb(112, 107, 97),
    dim: rgb(146, 140, 129),
    accent: rgb(166, 86, 12),
    success: rgb(47, 125, 79),
    success_fg: rgb(42, 107, 68),
    warn: rgb(169, 106, 20),
    warn_fg: rgb(140, 88, 14),
    danger: rgb(179, 58, 46),
    danger_fg: rgb(155, 47, 37),
    button_pressed: rgb(229, 222, 210),
    disabled_bg: rgb(233, 228, 218),
    disabled_fg: rgb(165, 158, 145),
    log_bg: rgb(251, 249, 244),
    log_info: rgb(73, 70, 63),
    log_sep: rgb(223, 216, 202),
    hover_fill: rgb(237, 231, 220),
    scroll_thumb: rgb(168, 160, 146),
    primary: rgb(255, 255, 255),
    primary_hover: rgb(252, 250, 245),
    primary_pressed: rgb(229, 222, 210),
    primary_ink: rgb(30, 29, 26),
};

static RESOLVED_THEME: AtomicU8 = AtomicU8::new(0);

fn palette() -> &'static Palette {
    if RESOLVED_THEME.load(Ordering::Relaxed) == 1 {
        &LIGHT_PALETTE
    } else {
        &DARK_PALETTE
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResolvedTheme {
    Dark,
    Light,
}

fn current_resolved_theme() -> ResolvedTheme {
    if RESOLVED_THEME.load(Ordering::Relaxed) == 1 {
        ResolvedTheme::Light
    } else {
        ResolvedTheme::Dark
    }
}

fn set_resolved_theme(theme: ResolvedTheme) {
    RESOLVED_THEME.store(
        if theme == ResolvedTheme::Light { 1 } else { 0 },
        Ordering::Relaxed,
    );
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    fn code(self) -> &'static str {
        match self {
            ThemeMode::Auto => "auto",
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        if code.eq_ignore_ascii_case("auto") || code.eq_ignore_ascii_case("system") {
            Some(ThemeMode::Auto)
        } else if code.eq_ignore_ascii_case("dark") {
            Some(ThemeMode::Dark)
        } else if code.eq_ignore_ascii_case("light") {
            Some(ThemeMode::Light)
        } else {
            None
        }
    }

    fn next(self) -> Self {
        match self {
            ThemeMode::Auto => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Auto,
        }
    }
}

fn theme_mode_name(mode: ThemeMode, lang: Lang) -> &'static str {
    match (lang, mode) {
        (Lang::Zh, ThemeMode::Auto) => "跟随系统",
        (Lang::Zh, ThemeMode::Dark) => "深色",
        (Lang::Zh, ThemeMode::Light) => "浅色",
        (Lang::En, ThemeMode::Auto) => "System",
        (Lang::En, ThemeMode::Dark) => "Dark",
        (Lang::En, ThemeMode::Light) => "Light",
    }
}

macro_rules! palette_colors {
    ($($fn_name:ident => $field:ident),* $(,)?) => {
        $(fn $fn_name() -> u32 { palette().$field })*
    };
}

palette_colors!(
    col_bg => bg,
    col_border => border,
    col_text => text,
    col_soft => soft,
    col_muted => muted,
    col_dim => dim,
    col_accent => accent,
    col_success => success,
    col_success_fg => success_fg,
    col_warn => warn,
    col_warn_fg => warn_fg,
    col_danger => danger,
    col_danger_fg => danger_fg,
    col_button_pressed => button_pressed,
    col_disabled_bg => disabled_bg,
    col_disabled_fg => disabled_fg,
    col_log_bg => log_bg,
    col_log_info => log_info,
    col_log_sep => log_sep,
    col_hover_fill => hover_fill,
    col_scroll_thumb => scroll_thumb,
    col_primary => primary,
    col_primary_hover => primary_hover,
    col_primary_pressed => primary_pressed,
    col_primary_ink => primary_ink,
);

fn system_theme() -> ResolvedTheme {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut value as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    if status == 0 && value == 1 {
        ResolvedTheme::Light
    } else {
        ResolvedTheme::Dark
    }
}

fn resolve_theme(mode: ThemeMode) -> ResolvedTheme {
    match mode {
        ThemeMode::Auto => system_theme(),
        ThemeMode::Dark => ResolvedTheme::Dark,
        ThemeMode::Light => ResolvedTheme::Light,
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(
        PathBuf::from(base)
            .join("JianyingExportPatch")
            .join("settings.ini"),
    )
}

fn load_theme_mode() -> ThemeMode {
    let Some(path) = settings_path() else {
        return ThemeMode::Auto;
    };
    let Ok(content) = fs::read_to_string(path) else {
        return ThemeMode::Auto;
    };
    for line in content.lines() {
        let line = line.trim_start_matches('\u{feff}');
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case("theme") {
                if let Some(mode) = ThemeMode::from_code(value.trim()) {
                    return mode;
                }
            }
        }
    }
    ThemeMode::Auto
}

fn save_theme_mode(mode: ThemeMode) -> std::io::Result<()> {
    let Some(path) = settings_path() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "APPDATA is not set",
        ));
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, format!("theme={}\n", mode.code()))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn make_font(family: &str, px: i32, weight: u32) -> HFONT {
    let face = wide(family);
    unsafe {
        CreateFontW(
            -px.max(8),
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
            face.as_ptr(),
        )
    }
}

struct Fonts {
    title: HFONT,
    subtitle: HFONT,
    h2: HFONT,
    body: HFONT,
    small: HFONT,
    button: HFONT,
    log: HFONT,
    badge: HFONT,
    status_title: HFONT,
    status_detail: HFONT,
    clear_small: HFONT,
}

impl Fonts {
    fn new(scale: f32, lang: Lang) -> Self {
        let family = match lang {
            Lang::Zh => "Microsoft YaHei UI",
            Lang::En => "Segoe UI",
        };
        let s = |v: f32| -> i32 { (v * scale).round() as i32 };
        Self {
            title: make_font(family, s(28.0), 700),
            subtitle: make_font(family, s(12.5), FW_NORMAL),
            h2: make_font(family, s(18.0), FW_SEMIBOLD),
            body: make_font(family, s(13.0), FW_NORMAL),
            small: make_font(family, s(11.0), FW_NORMAL),
            button: make_font(family, s(13.5), FW_SEMIBOLD),
            log: make_font(family, s(12.0), FW_NORMAL),
            badge: make_font(family, s(11.0), FW_SEMIBOLD),
            status_title: make_font(family, s(28.0), FW_SEMIBOLD),
            status_detail: make_font(family, s(12.5), FW_NORMAL),
            clear_small: make_font(family, s(11.0), FW_SEMIBOLD),
        }
    }

    fn delete(&self) {
        unsafe {
            for font in [
                self.title,
                self.subtitle,
                self.h2,
                self.body,
                self.small,
                self.button,
                self.log,
                self.badge,
                self.status_title,
                self.status_detail,
                self.clear_small,
            ] {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// GDI 绘制辅助
// ---------------------------------------------------------------------------

fn select_font(hdc: HDC, font: HFONT) {
    unsafe {
        SelectObject(hdc, font);
    }
}

fn text_width(hdc: HDC, text: &str) -> i32 {
    let buf: Vec<u16> = text.encode_utf16().collect();
    if buf.is_empty() {
        return 0;
    }
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        GetTextExtentPoint32W(hdc, buf.as_ptr(), buf.len() as i32, &mut size);
    }
    size.cx
}

fn char_width(hdc: HDC, ch: char) -> i32 {
    let mut buf = [0u16; 2];
    let units = ch.encode_utf16(&mut buf);
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        GetTextExtentPoint32W(hdc, units.as_ptr(), units.len() as i32, &mut size);
    }
    size.cx
}

fn draw_text(hdc: HDC, text: &str, x: i32, y: i32, font: HFONT, color: u32) {
    select_font(hdc, font);
    let buf: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        SetTextColor(hdc, color);
        TextOutW(hdc, x, y, buf.as_ptr(), buf.len() as i32);
    }
}

fn truncate_fit(hdc: HDC, text: &str, max_w: i32) -> String {
    if max_w <= 0 {
        return String::new();
    }
    if text_width(hdc, text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if text_width(hdc, &candidate) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

fn draw_text_fit(hdc: HDC, text: &str, x: i32, y: i32, max_w: i32, font: HFONT, color: u32) {
    select_font(hdc, font);
    let fitted = truncate_fit(hdc, text, max_w);
    if fitted.is_empty() {
        return;
    }
    let buf: Vec<u16> = fitted.encode_utf16().collect();
    unsafe {
        SetTextColor(hdc, color);
        TextOutW(hdc, x, y, buf.as_ptr(), buf.len() as i32);
    }
}

fn fill_rect(hdc: HDC, rect: RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(hdc, &rect, brush);
        DeleteObject(brush);
    }
}

fn rounded_rect(hdc: HDC, rect: RECT, radius: i32, fill: u32, border: u32, border_w: i32) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = if border_w > 0 {
            CreatePen(PS_SOLID, border_w, border)
        } else {
            GetStockObject(NULL_PEN)
        };
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(brush);
        if border_w > 0 {
            DeleteObject(pen);
        }
    }
}

fn is_no_start_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。' | '、' | '；' | '：' | '？' | '！' | '）' | '》' | '」' | '』' | '”' | '’' | '】' | '〕' | '…' | '·'
    )
}

fn wrap_text(hdc: HDC, text: &str, max_w: i32) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        // ASCII words stay together; CJK characters and punctuation can break anywhere.
        let mut tokens: Vec<String> = Vec::new();
        let mut word = String::new();
        for ch in paragraph.chars() {
            if ch.is_ascii() && !ch.is_ascii_whitespace() {
                word.push(ch);
            } else {
                if !word.is_empty() {
                    tokens.push(std::mem::take(&mut word));
                }
                tokens.push(ch.to_string());
            }
        }
        if !word.is_empty() {
            tokens.push(word);
        }

        let mut line = String::new();
        let mut line_w = 0;
        for token in tokens {
            let tw = text_width(hdc, &token);
            if line.is_empty() && token.trim().is_empty() {
                continue;
            }
            let single = token.chars().count() == 1;
            let no_start = single
                && token
                    .chars()
                    .next()
                    .map(is_no_start_punct)
                    .unwrap_or(false);
            if line_w + tw > max_w && !line.is_empty() && !no_start {
                out.push(std::mem::take(&mut line));
                line_w = 0;
            }
            if tw > max_w {
                for ch in token.chars() {
                    let cw = char_width(hdc, ch);
                    if line_w + cw > max_w && !line.is_empty() && !is_no_start_punct(ch) {
                        out.push(std::mem::take(&mut line));
                        line_w = 0;
                    }
                    line.push(ch);
                    line_w += cw;
                }
            } else {
                line.push_str(&token);
                line_w += tw;
            }
        }
        out.push(line);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn draw_wrapped(
    hdc: HDC,
    text: &str,
    x: i32,
    y: i32,
    max_w: i32,
    font: HFONT,
    color: u32,
    line_h: i32,
    max_lines: usize,
) {
    select_font(hdc, font);
    let mut lines = wrap_text(hdc, text, max_w);
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let with_more = format!("{last}…");
            *last = truncate_fit(hdc, &with_more, max_w);
        }
    }
    unsafe {
        SetTextColor(hdc, color);
    }
    for (i, line) in lines.iter().enumerate() {
        let buf: Vec<u16> = line.encode_utf16().collect();
        unsafe {
            TextOutW(hdc, x, y + i as i32 * line_h, buf.as_ptr(), buf.len() as i32);
        }
    }
}


#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonStyle {
    Primary,
    Ghost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnState {
    Normal,
    Hover,
    Pressed,
    Disabled,
}

fn draw_button(
    hdc: HDC,
    rect: RECT,
    text: &str,
    font: HFONT,
    style: ButtonStyle,
    state: BtnState,
    radius: i32,
) {
    let (bg, border, fg, fill) = match (style, state) {
        (ButtonStyle::Primary, BtnState::Disabled) => (col_disabled_bg(), 0, col_disabled_fg(), true),
        (ButtonStyle::Primary, BtnState::Hover) => (col_primary_hover(), col_accent(), col_primary_ink(), true),
        (ButtonStyle::Primary, BtnState::Pressed) => (col_primary_pressed(), col_accent(), col_primary_ink(), true),
        (ButtonStyle::Primary, BtnState::Normal) => (col_primary(), col_accent(), col_primary_ink(), true),
        (ButtonStyle::Ghost, BtnState::Disabled) => (0, 0, col_disabled_fg(), false),
        (ButtonStyle::Ghost, BtnState::Hover) => (col_hover_fill(), 0, col_text(), true),
        (ButtonStyle::Ghost, BtnState::Pressed) => (col_button_pressed(), 0, col_text(), true),
        (ButtonStyle::Ghost, BtnState::Normal) => (0, 0, col_soft(), false),
    };
    if fill {
        let border_w = if border == 0 {
            0
        } else if style == ButtonStyle::Primary {
            2
        } else {
            1
        };
        rounded_rect(hdc, rect, radius, bg, border, border_w);
    }
    select_font(hdc, font);
    let mut size = SIZE { cx: 0, cy: 0 };
    let buf: Vec<u16> = text.encode_utf16().collect();
    if buf.is_empty() {
        return;
    }
    let mut label = text.to_owned();
    unsafe {
        GetTextExtentPoint32W(hdc, buf.as_ptr(), buf.len() as i32, &mut size);
    }
    let inner_w = rect.right - rect.left - 16;
    if size.cx > inner_w {
        label = truncate_fit(hdc, text, inner_w);
    }
    let label_buf: Vec<u16> = label.encode_utf16().collect();
    let mut label_size = SIZE { cx: 0, cy: 0 };
    unsafe {
        GetTextExtentPoint32W(hdc, label_buf.as_ptr(), label_buf.len() as i32, &mut label_size);
        SetTextColor(hdc, fg);
        let dy = if state == BtnState::Pressed { 1 } else { 0 };
        TextOutW(
            hdc,
            rect.left + (rect.right - rect.left - label_size.cx) / 2,
            rect.top + (rect.bottom - rect.top - label_size.cy) / 2 + dy,
            label_buf.as_ptr(),
            label_buf.len() as i32,
        );
    }
}

// ---------------------------------------------------------------------------
// 布局
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Layout {
    status: RECT,
    card1: RECT,
    log: RECT,
    update_btn: RECT,
    theme_btn: RECT,
    lang_btn: RECT,
    refresh_btn: RECT,
    patch_btn: RECT,
    log_clear_btn: RECT,
}

impl Layout {
    fn new(w: i32, h: i32, scale: f32) -> Self {
        let s = |v: i32| -> i32 { (v as f32 * scale).round() as i32 };
        let margin = s(36);
        let gap = s(44);
        let header_h = s(88);
        let status_top = header_h + s(20);
        let status_h = s(104);
        let content_top = status_top + status_h + s(20);
        let content_bottom = h - s(28);

        let avail_w = (w - margin * 2 - gap).max(s(420));
        let max_left = (avail_w - s(300)).max(s(260)).min(avail_w - s(48));
        let min_left = s(520).min(max_left).max(s(260));
        let left_w = ((avail_w as f32 * 0.58).round() as i32).clamp(min_left, max_left);

        let status = RECT {
            left: margin,
            top: status_top,
            right: margin + left_w,
            bottom: status_top + status_h,
        };

        let card1 = RECT {
            left: margin,
            top: content_top,
            right: margin + left_w,
            bottom: content_bottom,
        };

        let log = RECT {
            left: margin + left_w + gap,
            top: status_top,
            right: w - margin,
            bottom: content_bottom,
        };

        let lang_btn = RECT {
            left: w - margin - s(82),
            top: s(25),
            right: w - margin,
            bottom: s(25) + s(32),
        };
        let theme_btn = RECT {
            left: lang_btn.left - s(8) - s(136),
            top: s(25),
            right: lang_btn.left - s(8),
            bottom: s(25) + s(32),
        };
        let update_btn = RECT {
            left: theme_btn.left - s(8) - s(128),
            top: s(25),
            right: theme_btn.left - s(8),
            bottom: s(25) + s(32),
        };
        let refresh_btn = RECT {
            left: status.right - s(82),
            top: status.top - s(4),
            right: status.right,
            bottom: status.top + s(26),
        };
        let patch_btn = RECT {
            left: card1.left,
            top: card1.bottom - s(50),
            right: card1.left + s(232),
            bottom: card1.bottom,
        };
        let log_clear_btn = RECT {
            left: log.right - s(18) - s(62),
            top: log.top + s(14),
            right: log.right - s(18),
            bottom: log.top + s(14) + s(28),
        };

        Self {
            status,
            card1,
            log,
            update_btn,
            theme_btn,
            lang_btn,
            refresh_btn,
            patch_btn,
            log_clear_btn,
        }
    }
}

// ---------------------------------------------------------------------------
// 应用状态与工作线程消息
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hot {
    None,
    Update,
    Theme,
    Lang,
    Refresh,
    Patch,
    ClearLog,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Patch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Success,
    Warn,
    Error,
}

struct LogEntry {
    level: Level,
    text: String,
}

struct LogMessage {
    level: Level,
    text: String,
}

enum JobPayload {
    Patch(Result<RuntimeReport, Error>),
    Update(Result<UpdateOutcome, Error>),
}

#[derive(Clone)]
struct PendingUpdate {
    version: String,
    path: PathBuf,
}

struct StatusView {
    dot: u32,
    title: String,
    detail: String,
    badge: String,
    badge_fg: u32,
}

struct App {
    hwnd: HWND,
    scale: f32,
    lang: Lang,
    theme_mode: ThemeMode,
    resolved_theme: ResolvedTheme,
    hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    fonts: Fonts,
    status: Option<StatusReport>,
    status_inflight: bool,
    status_started: Option<Instant>,
    busy: Option<Busy>,
    update_inflight: bool,
    pending_update: Option<PendingUpdate>,
    worker_thread: Option<JoinHandle<()>>,
    notice_thread: Option<JoinHandle<()>>,
    alive: Arc<AtomicBool>,
    closed: bool,
    logs: Vec<LogEntry>,
    log_scroll: usize,
    last_max_scroll: usize,
    hot: Hot,
    pressed: Option<Hot>,
    tracking_mouse: bool,
}

impl App {
    fn new(hwnd: HWND) -> Self {
        let mut lang = Lang::system();
        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            if args[i] == "--lang" && i + 1 < args.len() {
                if let Some(l) = Lang::from_code(&args[i + 1]) {
                    lang = l;
                }
                i += 2;
                continue;
            }
            if let Some(value) = args[i].strip_prefix("--lang=") {
                if let Some(l) = Lang::from_code(value) {
                    lang = l;
                }
            }
            i += 1;
        }
        Lang::set_current(lang);
        let theme_mode = load_theme_mode();
        let resolved_theme = resolve_theme(theme_mode);
        set_resolved_theme(resolved_theme);
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).clamp(1.0, 3.0) };
        let hinstance = unsafe { GetModuleHandleW(null()) };
        unsafe {
            let mut icon = LoadIconW(hinstance, 1 as *const u16);
            if icon.is_null() {
                icon = LoadIconW(null_mut(), IDI_APPLICATION);
            }
            Self {
                hwnd,
                scale,
                lang,
                theme_mode,
                resolved_theme,
                hicon: icon,
                fonts: Fonts::new(scale, lang),
                status: None,
                status_inflight: false,
                status_started: None,
                busy: None,
                update_inflight: false,
                pending_update: None,
                worker_thread: None,
                notice_thread: None,
                alive: Arc::new(AtomicBool::new(true)),
                closed: false,
                logs: Vec::new(),
                log_scroll: 0,
                last_max_scroll: 0,
                hot: Hot::None,
                pressed: None,
                tracking_mouse: false,
            }
        }
    }

    fn s(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    fn layout(&self) -> Layout {
        let mut rc: RECT = unsafe { zeroed() };
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
        }
        Layout::new(rc.right.max(1), rc.bottom.max(1), self.scale)
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    fn update_window_title(&self) {
        let title = wide(tr(self.lang, "剪映导出补丁", "Jianying Export Patch"));
        unsafe {
            SetWindowTextW(self.hwnd, title.as_ptr());
        }
    }

    fn on_create(&mut self) {
        self.update_window_title();
        unsafe {
            SetTimer(self.hwnd, TIMER_STATUS, 2500, None);
        }
        self.push_log(
            Level::Info,
            tr(
                self.lang,
                "已就绪。请先启动剪映并进入主界面，再点击“立即补丁”。",
                "Ready. Start JianyingPro and wait for its main window, then click Patch now.",
            )
            .to_string(),
        );
        let notice_hwnd = self.hwnd as usize;
        let notice_lang = self.lang;
        let notice_alive = self.alive.clone();
        match thread::Builder::new()
            .name("jep-notice-guard".to_string())
            .spawn(move || notice_guard(notice_hwnd, notice_lang, notice_alive))
        {
            Ok(handle) => self.notice_thread = Some(handle),
            Err(error) => self.push_log(
                Level::Error,
                match self.lang {
                    Lang::Zh => format!("无法启动安全通知屏蔽线程：{error}"),
                    Lang::En => format!("Could not start the safety-notice guard: {error}"),
                },
            ),
        }
        self.push_log(
            Level::Info,
            tr(
                self.lang,
                "安全通知屏蔽已开启：本工具运行期间会自动处理剪映的风险检查请求。",
                "Safety-notice guard is on: while this tool runs it neutralizes JianyingPro risk-check requests.",
            )
            .to_string(),
        );
        self.request_status();
    }

    fn push_log(&mut self, level: Level, text: String) {
        if self.closed {
            return;
        }
        let mut stamp: SYSTEMTIME = unsafe { zeroed() };
        unsafe {
            GetLocalTime(&mut stamp);
        }
        let entry = LogEntry {
            level,
            text: format!(
                "[{:02}:{:02}:{:02}] {}",
                stamp.wHour, stamp.wMinute, stamp.wSecond, text
            ),
        };
        if self.logs.len() >= LOG_LIMIT {
            let remove = self.logs.len() - LOG_LIMIT + 1;
            self.logs.drain(..remove);
        }
        self.logs.push(entry);
        self.log_scroll = 0;
        self.invalidate();
    }

    fn request_status(&mut self) {
        if self.closed || self.status_inflight {
            return;
        }
        self.status_inflight = true;
        self.status_started = Some(Instant::now());
        let lang = self.lang;
        let alive = self.alive.clone();
        let hwnd = self.hwnd as usize;
        let spawned = thread::Builder::new()
            .name("jep-status".to_string())
            .spawn(move || {
                let report = runtime::status(None, lang);
                if alive.load(Ordering::SeqCst) {
                    post_status(hwnd, report);
                }
            });
        if spawned.is_err() {
            self.status_inflight = false;
            self.status_started = None;
        }
    }

    fn patch_with_wait(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Patch);
        self.push_log(
            Level::Info,
            tr(self.lang, "正在应用运行时补丁…", "Applying runtime patch…").to_string(),
        );
        let hwnd = self.hwnd as usize;
        let lang = self.lang;
        let alive = self.alive.clone();
        let spawned = thread::Builder::new()
            .name("jep-patch".to_string())
            .spawn(move || {
                let result = patch_worker(hwnd, lang, &alive);
                if alive.load(Ordering::SeqCst) {
                    post_job(hwnd, JobPayload::Patch(result));
                }
            });
        match spawned {
            Ok(handle) => self.worker_thread = Some(handle),
            Err(_) => {
                self.busy = None;
                self.push_log(
                    Level::Error,
                    tr(self.lang, "无法创建补丁线程。", "Could not start the patch worker.").to_string(),
                );
            }
        }
        self.invalidate();
    }

    fn update_button_label(&self) -> &'static str {
        if self.pending_update.is_some() {
            tr(self.lang, "重启更新", "Restart update")
        } else if self.update_inflight {
            tr(self.lang, "正在检查…", "Checking…")
        } else {
            tr(self.lang, "检查更新", "Check update")
        }
    }

    fn check_updates(&mut self) {
        if self.update_inflight || self.busy.is_some() {
            return;
        }
        if let Some(pending) = self.pending_update.clone() {
            let current = match std::env::current_exe() {
                Ok(path) => path,
                Err(error) => {
                    self.push_log(
                        Level::Error,
                        format!(
                            "{}: {error}",
                            tr(self.lang, "无法确定当前程序路径", "Could not locate the running executable")
                        ),
                    );
                    self.invalidate();
                    return;
                }
            };
            match update::spawn_updater(&pending.path, &current, self.lang) {
                Ok(()) => {
                    let message = match self.lang {
                        Lang::Zh => format!(
                            "正在退出并安装 v{}，随后会自动重新打开。",
                            pending.version
                        ),
                        Lang::En => format!(
                            "Closing to install v{}, then the app will reopen automatically.",
                            pending.version
                        ),
                    };
                    self.push_log(Level::Info, message);
                    unsafe {
                        PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
                    }
                }
                Err(error) => {
                    let message = match self.lang {
                        Lang::Zh => format!("无法重启更新：{error}"),
                        Lang::En => format!("Could not restart into the update: {error}"),
                    };
                    self.push_log(Level::Error, message);
                    if !pending.path.is_file() {
                        self.pending_update = None;
                        self.push_log(
                            Level::Warn,
                            tr(
                                self.lang,
                                "下载的更新文件已不存在，请重新检查更新。",
                                "The downloaded update is missing; check for updates again.",
                            )
                            .to_string(),
                        );
                    }
                    self.invalidate();
                }
            }
            return;
        }

        self.update_inflight = true;
        self.push_log(
            Level::Info,
            tr(self.lang, "正在检查更新…", "Checking for updates…").to_string(),
        );
        let hwnd = self.hwnd as usize;
        let lang = self.lang;
        let alive = self.alive.clone();
        let spawned = thread::Builder::new()
            .name("jep-update".to_string())
            .spawn(move || {
                let result = (|| -> Result<UpdateOutcome, Error> {
                    let info = update::check_for_update(lang)?;
                    if !info.available {
                        return Ok(UpdateOutcome::UpToDate {
                            current: info.current,
                        });
                    }
                    let version = info.manifest.version.clone();
                    if alive.load(Ordering::SeqCst) {
                        let message = match lang {
                            Lang::Zh => format!("发现新版本 v{version}，正在下载并校验…"),
                            Lang::En => {
                                format!("Version v{version} is available; downloading and verifying…")
                            }
                        };
                        post_log(hwnd, Level::Info, message);
                    }
                    let path = update::download_update(&info.manifest, lang)?;
                    Ok(UpdateOutcome::Ready { version, path })
                })();
                if alive.load(Ordering::SeqCst) {
                    post_job(hwnd, JobPayload::Update(result));
                }
            });
        if spawned.is_err() {
            self.update_inflight = false;
            self.push_log(
                Level::Error,
                tr(self.lang, "无法创建更新线程。", "Could not start the update worker.").to_string(),
            );
        }
        self.invalidate();
    }

    fn theme_button_label(&self) -> String {
        let name = theme_mode_name(self.theme_mode, self.lang);
        match self.lang {
            Lang::Zh => format!("主题：{name}"),
            Lang::En => format!("Theme: {name}"),
        }
    }

    fn apply_theme(&mut self) {
        let resolved = resolve_theme(self.theme_mode);
        self.resolved_theme = resolved;
        set_resolved_theme(resolved);
        apply_dwm(self.hwnd, resolved);
        self.invalidate();
    }

    fn toggle_theme(&mut self) {
        self.theme_mode = self.theme_mode.next();
        self.apply_theme();
        let message = match self.lang {
            Lang::Zh => format!("界面外观：{}。", theme_mode_name(self.theme_mode, self.lang)),
            Lang::En => format!("Appearance: {}.", theme_mode_name(self.theme_mode, self.lang)),
        };
        self.push_log(Level::Info, message);
        if let Err(error) = save_theme_mode(self.theme_mode) {
            let warning = match self.lang {
                Lang::Zh => format!("外观设置未能保存：{error}"),
                Lang::En => format!("Could not save theme setting: {error}"),
            };
            self.push_log(Level::Warn, warning);
        }
    }

    fn on_system_theme_change(&mut self) {
        if self.theme_mode != ThemeMode::Auto {
            return;
        }
        let resolved = system_theme();
        if resolved == self.resolved_theme {
            return;
        }
        self.resolved_theme = resolved;
        set_resolved_theme(resolved);
        apply_dwm(self.hwnd, resolved);
        let message = match (self.lang, resolved) {
            (Lang::Zh, ResolvedTheme::Dark) => "已跟随系统切换到深色外观。",
            (Lang::Zh, ResolvedTheme::Light) => "已跟随系统切换到浅色外观。",
            (Lang::En, ResolvedTheme::Dark) => "Following Windows: switched to dark appearance.",
            (Lang::En, ResolvedTheme::Light) => "Following Windows: switched to light appearance.",
        };
        self.push_log(Level::Info, message.to_string());
        self.invalidate();
    }

    fn toggle_language(&mut self) {
        self.lang = match self.lang {
            Lang::Zh => Lang::En,
            Lang::En => Lang::Zh,
        };
        Lang::set_current(self.lang);
        self.fonts.delete();
        self.fonts = Fonts::new(self.scale, self.lang);
        self.update_window_title();
        self.push_log(
            Level::Info,
            tr(
                self.lang,
                "界面语言已切换为中文。",
                "Language switched to English.",
            )
            .to_string(),
        );
        self.status_inflight = false;
        self.status_started = None;
        self.request_status();
        self.invalidate();
    }

    fn log_report(&mut self, report: &RuntimeReport) {
        let written = report.sites.iter().filter(|s| s.after.is_some()).count();
        let already = report.sites.iter().filter(|s| s.already).count();
        let hit_changed = report.hits.iter().filter(|h| h.after.is_some()).count();
        let message = match self.lang {
            Lang::Zh => format!(
                "内存补丁完成：写入 {written} 个代码点，{already} 个原本已就绪，清零 {hit_changed} 个拦截对象。"
            ),
            Lang::En => format!(
                "Patch complete: {written} code sites written, {already} already ready, {hit_changed} blocker object(s) cleared."
            ),
        };
        let level = if report.errors.is_empty() { Level::Success } else { Level::Warn };
        self.push_log(level, message);
        for error in &report.errors {
            self.push_log(
                Level::Error,
                format!("{}: {error}", tr(self.lang, "错误", "Error")),
            );
        }
    }

    fn finish_patch(&mut self, result: Result<RuntimeReport, Error>) {
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
        self.busy = None;
        match result {
            Ok(report) => self.log_report(&report),
            Err(error) => self.push_log(
                Level::Error,
                format!("{}: {error}", tr(self.lang, "错误", "Error")),
            ),
        }
        self.request_status();
        self.invalidate();
    }

    fn finish_update(&mut self, result: Result<UpdateOutcome, Error>) {
        self.update_inflight = false;
        match result {
            Ok(UpdateOutcome::UpToDate { current }) => {
                let message = match self.lang {
                    Lang::Zh => format!("当前已是最新版本（v{current}）。"),
                    Lang::En => format!("You are up to date (v{current})."),
                };
                self.push_log(Level::Success, message);
            }
            Ok(UpdateOutcome::Ready { version, path }) => {
                let message = match self.lang {
                    Lang::Zh => format!(
                        "新版本 v{version} 已下载并通过校验。点击“重启更新”完成替换。"
                    ),
                    Lang::En => format!(
                        "Version v{version} was downloaded and verified. Click “Restart update” to finish."
                    ),
                };
                self.push_log(Level::Success, message);
                self.pending_update = Some(PendingUpdate { version, path });
            }
            Err(error) => {
                let message = match self.lang {
                    Lang::Zh => format!("检查更新失败：{error}"),
                    Lang::En => format!("Update check failed: {error}"),
                };
                self.push_log(Level::Error, message);
            }
        }
        self.invalidate();
    }

    fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.alive.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.notice_thread.take() {
            let _ = handle.join();
        }
    }

    // -----------------------------------------------------------------------
    // 事件处理
    // -----------------------------------------------------------------------

    fn on_timer(&mut self) {
        if self.closed {
            return;
        }
        if self
            .status_started
            .map(|t| t.elapsed() > Duration::from_secs(8))
            .unwrap_or(false)
        {
            self.status_inflight = false;
            self.status_started = None;
        }
        self.request_status();
    }

    fn on_job_message(&mut self, lparam: LPARAM) {
        if lparam == 0 {
            return;
        }
        let payload = unsafe { *Box::from_raw(lparam as *mut JobPayload) };
        match payload {
            JobPayload::Patch(result) => self.finish_patch(result),
            JobPayload::Update(result) => self.finish_update(result),
        }
    }

    fn on_log_message(&mut self, lparam: LPARAM) {
        if lparam == 0 {
            return;
        }
        let message = unsafe { *Box::from_raw(lparam as *mut LogMessage) };
        for line in message.text.lines() {
            let line = line.trim_end();
            if !line.is_empty() {
                self.push_log(message.level, line.to_string());
            }
        }
    }

    fn on_status_message(&mut self, lparam: LPARAM) {
        if lparam == 0 {
            return;
        }
        let report = unsafe { *Box::from_raw(lparam as *mut StatusReport) };
        self.status = Some(report);
        self.status_inflight = false;
        self.status_started = None;
        self.invalidate();
    }

    fn enabled(&self, hot: Hot) -> bool {
        match hot {
            Hot::Update => !self.update_inflight && self.busy.is_none(),
            Hot::Theme => true,
            Hot::Lang => true,
            Hot::Refresh => !self.status_inflight,
            Hot::Patch => self.busy.is_none(),
            Hot::ClearLog => !self.logs.is_empty(),
            Hot::None => false,
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hot {
        let l = self.layout();
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let hot = if inside(l.update_btn) {
            Hot::Update
        } else if inside(l.theme_btn) {
            Hot::Theme
        } else if inside(l.lang_btn) {
            Hot::Lang
        } else if inside(l.refresh_btn) {
            Hot::Refresh
        } else if inside(l.patch_btn) {
            Hot::Patch
        } else if inside(l.log_clear_btn) {
            Hot::ClearLog
        } else {
            Hot::None
        };
        if self.enabled(hot) {
            hot
        } else {
            Hot::None
        }
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        let (x, y) = point(lparam);
        let hot = self.hit(x, y);
        let changed = hot != self.hot;
        self.hot = hot;
        if !self.tracking_mouse {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                TrackMouseEvent(&mut track);
            }
            self.tracking_mouse = true;
        }
        if changed {
            self.invalidate();
        }
    }

    fn on_mouse_leave(&mut self) {
        self.hot = Hot::None;
        self.tracking_mouse = false;
        self.invalidate();
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        let (x, y) = point(lparam);
        let hot = self.hit(x, y);
        if hot != Hot::None {
            self.pressed = Some(hot);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.invalidate();
        }
    }

    fn on_lbutton_up(&mut self, lparam: LPARAM) {
        let (x, y) = point(lparam);
        let hot = self.hit(x, y);
        let pressed = self.pressed.take();
        unsafe {
            ReleaseCapture();
        }
        if let Some(pressed) = pressed {
            if Some(pressed) == Some(hot) {
                self.on_click(pressed);
            }
        }
        self.invalidate();
    }

    fn on_capture_changed(&mut self) {
        if self.pressed.take().is_some() {
            self.invalidate();
        }
    }

    fn on_mouse_wheel(&mut self, wparam: WPARAM) {
        let delta = (((wparam >> 16) & 0xffff) as i16) as i32;
        if delta > 0 {
            self.log_scroll = self
                .log_scroll
                .saturating_add(3)
                .min(self.last_max_scroll);
        } else if delta < 0 {
            self.log_scroll = self.log_scroll.saturating_sub(3);
        }
        self.invalidate();
    }

    fn on_click(&mut self, hot: Hot) {
        match hot {
            Hot::Update => self.check_updates(),
            Hot::Theme => self.toggle_theme(),
            Hot::Lang => self.toggle_language(),
            Hot::Refresh => {
                self.status_inflight = false;
                self.status_started = None;
                self.request_status();
                self.invalidate();
            }
            Hot::Patch => self.patch_with_wait(),
            Hot::ClearLog => {
                self.logs.clear();
                self.log_scroll = 0;
                self.last_max_scroll = 0;
                self.invalidate();
            }
            Hot::None => {}
        }
    }

    fn on_get_minmax(&self, lparam: LPARAM) {
        if lparam == 0 {
            return;
        }
        let info = lparam as *mut MINMAXINFO;
        let mut work = work_area();
        if work.right <= work.left || work.bottom <= work.top {
            work = RECT {
                left: 0,
                top: 0,
                right: unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(0) },
                bottom: unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(1) },
            };
        }
        let min_w = self.s(1060).min(work.right - work.left);
        let min_h = self.s(700).min(work.bottom - work.top);
        unsafe {
            (*info).ptMinTrackSize.x = min_w;
            (*info).ptMinTrackSize.y = min_h;
        }
    }

    // -----------------------------------------------------------------------
    // 绘制
    // -----------------------------------------------------------------------

    fn button_state(&self, hot: Hot) -> BtnState {
        if !self.enabled(hot) {
            BtnState::Disabled
        } else if self.hot == hot && self.pressed == Some(hot) {
            BtnState::Pressed
        } else if self.hot == hot {
            BtnState::Hover
        } else {
            BtnState::Normal
        }
    }

    fn status_view(&self) -> StatusView {
        let lang = self.lang;
        let Some(report) = &self.status else {
            return StatusView {
                dot: col_muted(),
                title: tr(lang, "正在检测剪映专业版…", "Checking for JianyingPro…").to_string(),
                detail: tr(lang, "正在读取进程和补丁状态", "Reading process and patch status").to_string(),
                badge: tr(lang, "检测中", "Checking").to_string(),
                badge_fg: col_accent(),
            };
        };
        if report.processes.is_empty() {
            let access_denied = report
                .errors
                .iter()
                .any(|e| e.contains("OpenProcess"));
            let has_errors = !report.errors.is_empty();
            return StatusView {
                dot: col_warn(),
                title: if access_denied {
                    tr(
                        lang,
                        "权限不足，无法读取剪映进程",
                        "Access denied: cannot read JianyingPro",
                    )
                    .to_string()
                } else if has_errors {
                    tr(lang, "未检测到可访问的剪映进程", "No accessible JianyingPro process").to_string()
                } else {
                    tr(lang, "未检测到剪映专业版", "JianyingPro is not running").to_string()
                },
                detail: if access_denied {
                    tr(
                        lang,
                        "请关闭本窗口，右键程序选择“以管理员身份运行”。",
                        "Close this window, then right-click the exe and choose Run as administrator.",
                    )
                    .to_string()
                } else if has_errors {
                    report.errors[0].clone()
                } else {
                    tr(
                        lang,
                        "请先启动剪映专业版并进入主界面，再点击“立即补丁”。",
                        "Start JianyingPro, wait for its main window, then click Patch now.",
                    )
                    .to_string()
                },
                badge: if access_denied {
                    tr(lang, "需管理员", "Admin required").to_string()
                } else {
                    tr(lang, "等待中", "Waiting").to_string()
                },
                badge_fg: col_warn_fg(),
            };
        }
        let primary = report
            .processes
            .iter()
            .find(|p| p.error.is_some())
            .or_else(|| {
                report
                    .processes
                    .iter()
                    .find(|p| p.pending > 0 || p.unknown > 0)
            })
            .unwrap_or(&report.processes[0]);
        let any_error = report.processes.iter().any(|p| p.error.is_some());
        let any_pending = report.processes.iter().any(|p| p.pending > 0);
        let any_unknown = report.processes.iter().any(|p| p.unknown > 0);
        let all_ready = !any_error
            && !any_pending
            && !any_unknown
            && report.processes.iter().all(|p| p.applied > 0);

        let title = format!(
            "{} · PID {}",
            tr(lang, "剪映运行中", "JianyingPro running"),
            primary.pid
        );
        let detail = if let Some(error) = &primary.error {
            format!("{}: {error}", tr(lang, "结构校验失败", "Layout check failed"))
        } else {
            let total = primary.applied + primary.pending + primary.unknown;
            let mut text = format!(
                "VECreator {} · {}/{} {}",
                primary.layout_label,
                primary.applied,
                total,
                tr(lang, "代码点已应用", "sites applied")
            );
            if report.processes.len() > 1 {
                text.push_str(&format!(
                    " · +{} {}",
                    report.processes.len() - 1,
                    tr(lang, "个进程", "more")
                ));
            }
            if primary.unknown > 0 {
                text.push_str(&format!(
                    " · {} {}",
                    primary.unknown,
                    tr(lang, "个未知点", "unknown")
                ));
            }
            text
        };

        if all_ready {
            StatusView {
                dot: col_success(),
                title,
                detail,
                badge: tr(lang, "已就绪", "Ready").to_string(),
                badge_fg: col_success_fg(),
            }
        } else if any_error {
            StatusView {
                dot: col_danger(),
                title,
                detail,
                badge: tr(lang, "需检查", "Check").to_string(),
                badge_fg: col_danger_fg(),
            }
        } else if any_pending {
            StatusView {
                dot: col_warn(),
                title,
                detail,
                badge: tr(lang, "待补丁", "Patch needed").to_string(),
                badge_fg: col_warn_fg(),
            }
        } else {
            StatusView {
                dot: col_warn(),
                title,
                detail,
                badge: tr(lang, "需检查", "Check").to_string(),
                badge_fg: col_warn_fg(),
            }
        }
    }

    fn paint_to(&mut self, hdc: HDC, w: i32, h: i32) {
        let l = self.layout();
        let s = |v: i32| self.s(v);
        fill_rect(
            hdc,
            RECT { left: 0, top: 0, right: w, bottom: h },
            col_bg(),
        );
        unsafe {
            SetBkMode(hdc, TRANSPARENT as i32);
        }

        // 头部只保留图标、名称、版本和语言入口，不做光晕或渐变装饰。
        let icon_x = s(36);
        let icon_y = s(23);
        let icon_sz = s(42);
        if !self.hicon.is_null() {
            unsafe {
                DrawIconEx(hdc, icon_x, icon_y, self.hicon, icon_sz, icon_sz, 0, null_mut(), 3);
            }
        } else {
            rounded_rect(
                hdc,
                RECT {
                    left: icon_x,
                    top: icon_y,
                    right: icon_x + icon_sz,
                    bottom: icon_y + icon_sz,
                },
                s(10),
                col_accent(),
                0,
                0,
            );
        }
        let title_x = icon_x + icon_sz + s(14);
        draw_text(
            hdc,
            tr(self.lang, "剪映导出补丁", "Jianying Export Patch"),
            title_x,
            s(14),
            self.fonts.title,
            col_text(),
        );
        draw_text(
            hdc,
            tr(self.lang, "运行时内存补丁", "In-memory runtime patcher"),
            title_x + s(1),
            s(52),
            self.fonts.subtitle,
            col_muted(),
        );

        // 主题、语言入口用轻量文本按钮；版本号只是安静的一行说明。
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        select_font(hdc, self.fonts.small);
        let version_w = text_width(hdc, &version);
        draw_text(
            hdc,
            &version,
            l.update_btn.left - s(18) - version_w,
            s(34),
            self.fonts.small,
            col_dim(),
        );
        let update_label = self.update_button_label();
        draw_button(
            hdc,
            l.update_btn,
            update_label,
            self.fonts.small,
            ButtonStyle::Ghost,
            self.button_state(Hot::Update),
            s(8),
        );
        let theme_label = self.theme_button_label();
        draw_button(
            hdc,
            l.theme_btn,
            &theme_label,
            self.fonts.small,
            ButtonStyle::Ghost,
            self.button_state(Hot::Theme),
            s(8),
        );
        draw_button(
            hdc,
            l.lang_btn,
            self.lang.switch_label(),
            self.fonts.button,
            ButtonStyle::Ghost,
            self.button_state(Hot::Lang),
            s(8),
        );

        fill_rect(
            hdc,
            RECT {
                left: s(36),
                top: s(87),
                right: w - s(36),
                bottom: s(88),
            },
            col_log_sep(),
        );

        self.paint_status(hdc, &l);
        self.paint_cards(hdc, &l);
        self.paint_log(hdc, &l);
    }

    fn paint_status(&self, hdc: HDC, l: &Layout) {
        let s = |v: i32| self.s(v);
        let r = l.status;
        let view = self.status_view();

        draw_text(
            hdc,
            tr(self.lang, "当前状态", "Current status"),
            r.left,
            r.top - s(2),
            self.fonts.small,
            col_dim(),
        );

        let dot = RECT {
            left: r.left,
            top: r.top + s(37),
            right: r.left + s(10),
            bottom: r.top + s(47),
        };
        rounded_rect(hdc, dot, s(5), view.dot, 0, 0);

        let text_left = r.left + s(20);
        let title_room = (l.refresh_btn.left - s(16) - text_left).max(s(80));
        draw_text_fit(
            hdc,
            &view.title,
            text_left,
            r.top + s(24),
            title_room,
            self.fonts.status_title,
            col_text(),
        );

        select_font(hdc, self.fonts.badge);
        let badge_w = text_width(hdc, &view.badge);
        let detail_room = (r.right - badge_w - s(16) - text_left).max(s(80));
        draw_text_fit(
            hdc,
            &view.detail,
            text_left,
            r.top + s(66),
            detail_room,
            self.fonts.status_detail,
            col_soft(),
        );
        draw_text(
            hdc,
            &view.badge,
            r.right - badge_w,
            r.top + s(68),
            self.fonts.badge,
            view.badge_fg,
        );

        draw_button(
            hdc,
            l.refresh_btn,
            tr(self.lang, "刷新", "Refresh"),
            self.fonts.small,
            ButtonStyle::Ghost,
            self.button_state(Hot::Refresh),
            s(8),
        );
    }

    fn paint_cards(&self, hdc: HDC, l: &Layout) {
        let s = |v: i32| self.s(v);
        let r = l.card1;
        let text_x = r.left;
        let max_w = (r.right - text_x).max(s(160));

        draw_text(
            hdc,
            tr(self.lang, "运行时补丁", "Runtime patch"),
            text_x,
            r.top,
            self.fonts.h2,
            col_text(),
        );
        let note = if self.busy == Some(Busy::Patch) {
            tr(self.lang, "正在应用…", "Applying…")
        } else {
            tr(self.lang, "一次性", "One-shot")
        };
        select_font(hdc, self.fonts.small);
        let note_w = text_width(hdc, note);
        draw_text(
            hdc,
            note,
            (r.right - note_w).max(text_x + s(80)),
            r.top + s(5),
            self.fonts.small,
            col_accent(),
        );

        let desc = tr(
            self.lang,
            "写入 5 个校验通过的代码点，并清零当前拦截对象。\n请先启动剪映并进入主界面；关闭或重启后需要重新应用。",
            "Write 5 verified code sites and clear existing blocker objects.\nStart JianyingPro and open its main window first. Re-apply after a restart.",
        );
        draw_wrapped(
            hdc,
            desc,
            text_x,
            r.top + s(38),
            max_w,
            self.fonts.body,
            col_muted(),
            s(23),
            3,
        );

        let facts = [
            (
                tr(self.lang, "代码点", "Code sites"),
                tr(self.lang, "5 个，写入前逐点校验", "5, verified before writing"),
            ),
            (
                tr(self.lang, "拦截对象", "Blocker objects"),
                tr(
                    self.lang,
                    "当前进程中已存在的对象",
                    "existing objects in this process",
                ),
            ),
        ];
        let label_w = s(96);
        let mut y = r.top + s(124);
        for (label, value) in facts {
            if y + s(28) > l.patch_btn.top - s(16) {
                break;
            }
            draw_text(hdc, label, text_x, y + s(3), self.fonts.small, col_dim());
            draw_text_fit(
                hdc,
                value,
                text_x + label_w,
                y,
                (max_w - label_w).max(s(80)),
                self.fonts.body,
                col_soft(),
            );
            y += s(31);
        }

        let (label, state) = if self.busy == Some(Busy::Patch) {
            (tr(self.lang, "正在应用…", "Applying…"), BtnState::Disabled)
        } else {
            (
                tr(self.lang, "立即补丁", "Patch now"),
                self.button_state(Hot::Patch),
            )
        };
        draw_button(
            hdc,
            l.patch_btn,
            label,
            self.fonts.button,
            ButtonStyle::Primary,
            state,
            s(10),
        );

        let credit_label = tr(self.lang, "贡献者：", "Contributor: ");
        let credit_name = "Minecraft_1314";
        select_font(hdc, self.fonts.small);
        let credit_label_w = text_width(hdc, credit_label);
        let credit_name_w = text_width(hdc, credit_name);
        let credit_x = r.right - credit_label_w - credit_name_w;
        if credit_x >= l.patch_btn.right + s(16) {
            let credit_y = l.patch_btn.top + s(17);
            draw_text(
                hdc,
                credit_label,
                credit_x,
                credit_y,
                self.fonts.small,
                col_dim(),
            );
            draw_text(
                hdc,
                credit_name,
                credit_x + credit_label_w,
                credit_y,
                self.fonts.small,
                col_soft(),
            );
        }
    }

    fn paint_log(&mut self, hdc: HDC, l: &Layout) {
        let scale = self.scale;
        let s = move |v: i32| -> i32 { (v as f32 * scale).round() as i32 };
        let r = l.log;
        rounded_rect(hdc, r, s(14), col_log_bg(), col_border(), 1);

        draw_text(
            hdc,
            tr(self.lang, "运行日志", "Activity"),
            r.left + s(22),
            r.top + s(15),
            self.fonts.h2,
            col_text(),
        );
        select_font(hdc, self.fonts.h2);
        let title_w = text_width(hdc, tr(self.lang, "运行日志", "Activity"));
        let count_text = match self.lang {
            Lang::Zh => format!("{} 条", self.logs.len()),
            Lang::En => match self.logs.len() {
                1 => "1 entry".to_string(),
                count => format!("{count} entries"),
            },
        };
        draw_text(
            hdc,
            &count_text,
            r.left + s(22) + title_w + s(10),
            r.top + s(22),
            self.fonts.small,
            col_dim(),
        );
        draw_button(
            hdc,
            l.log_clear_btn,
            tr(self.lang, "清空", "Clear"),
            self.fonts.clear_small,
            ButtonStyle::Ghost,
            self.button_state(Hot::ClearLog),
            s(7),
        );
        fill_rect(
            hdc,
            RECT {
                left: r.left + s(20),
                top: r.top + s(55),
                right: r.right - s(20),
                bottom: r.top + s(56),
            },
            col_log_sep(),
        );

        let content_left = r.left + s(22);
        let content_top = r.top + s(68);
        let content_right = r.right - s(20);
        let content_bottom = r.bottom - s(32);
        let line_h = s(22);
        let visible = ((content_bottom - content_top) / line_h).max(1) as usize;

        select_font(hdc, self.fonts.log);
        let max_text_w = (content_right - content_left - s(12)).max(s(80));
        let mut lines: Vec<(String, Level)> = Vec::new();
        for entry in &self.logs {
            select_font(hdc, self.fonts.log);
            for piece in wrap_text(hdc, &entry.text, max_text_w) {
                lines.push((piece, entry.level));
            }
        }
        let total = lines.len();
        let max_scroll = total.saturating_sub(visible);
        self.last_max_scroll = max_scroll;
        if self.log_scroll > max_scroll {
            self.log_scroll = max_scroll;
        }
        let start = if total > visible {
            total - visible - self.log_scroll
        } else {
            0
        };

        let saved = unsafe { SaveDC(hdc) };
        unsafe {
            IntersectClipRect(hdc, content_left, content_top, content_right, content_bottom);
            SetBkMode(hdc, TRANSPARENT as i32);
        }
        if lines.is_empty() {
            draw_text(
                hdc,
                tr(self.lang, "暂无日志", "No activity yet"),
                content_left,
                content_top + s(2),
                self.fonts.log,
                col_muted(),
            );
        } else {
            select_font(hdc, self.fonts.log);
            for (row, (line, level)) in lines.iter().enumerate().skip(start).take(visible) {
                let y = content_top + (row - start) as i32 * line_h;
                let color = match level {
                    Level::Info => col_log_info(),
                    Level::Success => col_success_fg(),
                    Level::Warn => col_warn_fg(),
                    Level::Error => col_danger_fg(),
                };
                let buf: Vec<u16> = line.encode_utf16().collect();
                unsafe {
                    SetTextColor(hdc, color);
                    TextOutW(hdc, content_left, y, buf.as_ptr(), buf.len() as i32);
                }
            }
        }
        unsafe {
            RestoreDC(hdc, saved);
        }

        // 滚动条只画滑块，不额外加轨道线。
        if max_scroll > 0 {
            let track = RECT {
                left: content_right - s(1),
                top: content_top,
                right: content_right + s(3),
                bottom: content_bottom,
            };
            let track_h = track.bottom - track.top;
            let thumb_h = ((track_h as f32) * visible as f32 / total as f32).round() as i32;
            let thumb_h = thumb_h.clamp(s(22), track_h);
            let pos = if max_scroll == 0 {
                0.0
            } else {
                (max_scroll - self.log_scroll) as f32 / max_scroll as f32
            };
            let thumb_top = track.top + ((track_h - thumb_h) as f32 * pos).round() as i32;
            rounded_rect(
                hdc,
                RECT {
                    left: track.left,
                    top: thumb_top,
                    right: track.right,
                    bottom: thumb_top + thumb_h,
                },
                s(2),
                col_scroll_thumb(),
                0,
                0,
            );
        }

    }

    fn on_paint(&mut self) {
        let mut ps: PAINTSTRUCT = unsafe { zeroed() };
        unsafe {
            let hdc = BeginPaint(self.hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(self.hwnd, &mut rc);
            let w = rc.right;
            let h = rc.bottom;
            if w > 0 && h > 0 {
                let mem = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, w, h);
                if !mem.is_null() && !bmp.is_null() {
                    let old = SelectObject(mem, bmp);
                    self.paint_to(mem, w, h);
                    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
                    SelectObject(mem, old);
                    DeleteObject(bmp);
                    DeleteDC(mem);
                } else {
                    if !bmp.is_null() {
                        DeleteObject(bmp);
                    }
                    if !mem.is_null() {
                        DeleteDC(mem);
                    }
                }
            }
            EndPaint(self.hwnd, &ps);
        }
    }
}

// ---------------------------------------------------------------------------
// 线程消息投递
// ---------------------------------------------------------------------------

fn post_log(hwnd: usize, level: Level, text: String) {
    let payload = Box::new(LogMessage { level, text });
    let ptr = Box::into_raw(payload);
    let ok = unsafe { PostMessageW(hwnd as HWND, WM_APP_LOG, 0, ptr as isize) };
    if ok == 0 {
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
}

fn post_job(hwnd: usize, payload: JobPayload) {
    let ptr = Box::into_raw(Box::new(payload));
    let ok = unsafe { PostMessageW(hwnd as HWND, WM_APP_JOB, 0, ptr as isize) };
    if ok == 0 {
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
}

fn notice_guard(hwnd: usize, lang: Lang, alive: Arc<AtomicBool>) {
    let mut patched: HashSet<u32> = HashSet::new();
    let mut unsupported: HashSet<u32> = HashSet::new();
    let mut failures: HashMap<u32, String> = HashMap::new();
    let mut closed: HashSet<isize> = HashSet::new();
    let mut close_failed_logged: HashSet<isize> = HashSet::new();
    let mut last_revalidate = Instant::now();

    while alive.load(Ordering::SeqCst) {
        if last_revalidate.elapsed() >= Duration::from_secs(5) {
            patched.clear();
            last_revalidate = Instant::now();
        }
        let self_pid = std::process::id();
        let pids: Vec<u32> = runtime::app_process_ids()
            .into_iter()
            .filter(|pid| *pid != self_pid)
            .collect();
        patched.retain(|pid| pids.contains(pid));
        unsupported.retain(|pid| pids.contains(pid));
        failures.retain(|pid, _| pids.contains(pid));

        for &pid in &pids {
            if patched.contains(&pid) || unsupported.contains(&pid) {
                continue;
            }
            match notice::patch_process(pid) {
                NoticePatchState::PatchedNow => {
                    patched.insert(pid);
                    failures.remove(&pid);
                    let message = match lang {
                        Lang::Zh => format!(
                            "安全通知已屏蔽：已替换剪映进程的风险检查接口（PID {pid}）。"
                        ),
                        Lang::En => format!(
                            "Safety notice disabled: risk-check endpoint patched in JianyingPro (PID {pid})."
                        ),
                    };
                    post_log(hwnd, Level::Success, message);
                }
                NoticePatchState::AlreadyPatched => {
                    patched.insert(pid);
                    failures.remove(&pid);
                }
                NoticePatchState::Unsupported => {
                    unsupported.insert(pid);
                    let message = match lang {
                        Lang::Zh => format!(
                            "未能屏蔽安全通知：当前剪映版本中找不到风险检查接口（PID {pid}）。"
                        ),
                        Lang::En => format!(
                            "Safety-notice guard: risk-check endpoint not found in this JianyingPro version (PID {pid})."
                        ),
                    };
                    post_log(hwnd, Level::Warn, message);
                }
                NoticePatchState::NotLoaded | NoticePatchState::Unavailable => {}
                NoticePatchState::Failed(reason) => {
                    let changed = failures.get(&pid) != Some(&reason);
                    failures.insert(pid, reason.clone());
                    if changed {
                        let message = match lang {
                            Lang::Zh => {
                                format!("安全通知屏蔽失败（PID {pid}）：{reason}")
                            }
                            Lang::En => {
                                format!("Safety-notice patch failed (PID {pid}): {reason}")
                            }
                        };
                        post_log(hwnd, Level::Error, message);
                    }
                }
            }
        }

        let current = notice::notice_windows();
        for &window in &current {
            if closed.contains(&window) {
                continue;
            }
            let sent = notice::close_window(window);
            if sent {
                closed.insert(window);
                close_failed_logged.remove(&window);
                let message = match lang {
                    Lang::Zh => "检测到安全通知窗口，已请求关闭。".to_string(),
                    Lang::En => {
                        "A safety-notice window was detected and asked to close.".to_string()
                    }
                };
                post_log(hwnd, Level::Info, message);
            } else if close_failed_logged.insert(window) {
                let message = match lang {
                    Lang::Zh => format!(
                        "检测到安全通知窗口，但关闭请求发送失败（错误 {}），将在窗口关闭前继续重试。",
                        std::io::Error::last_os_error()
                    ),
                    Lang::En => format!(
                        "A safety-notice window was detected, but the close request failed ({}); retrying until it closes.",
                        std::io::Error::last_os_error()
                    ),
                };
                post_log(hwnd, Level::Warn, message);
            }
        }
        closed.retain(|window| current.contains(window));
        close_failed_logged.retain(|window| current.contains(window));
        thread::sleep(Duration::from_millis(200));
    }
}

fn post_status(hwnd: usize, report: StatusReport) {
    let ptr = Box::into_raw(Box::new(report));
    let ok = unsafe { PostMessageW(hwnd as HWND, WM_APP_STATUS, 0, ptr as isize) };
    if ok == 0 {
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
}

fn patch_worker(hwnd: usize, lang: Lang, alive: &AtomicBool) -> Result<RuntimeReport, Error> {
    let started = Instant::now();
    let mut waiting = false;
    loop {
        if !alive.load(Ordering::SeqCst) {
            return Err(Error::NoTarget("cancelled".to_string()));
        }
        match runtime::execute(None, false, lang) {
            Ok(report) => return Ok(report),
            Err(Error::NoTarget(_)) if started.elapsed() < PATCH_WAIT => {
                if !waiting {
                    waiting = true;
                    post_log(
                        hwnd,
                        Level::Info,
                        tr(
                            lang,
                            "未检测到剪映，正在等待 VECreator.dll 加载…",
                            "JianyingPro not detected yet; waiting for VECreator.dll to load…",
                        )
                        .to_string(),
                    );
                }
                thread::sleep(Duration::from_millis(400));
            }
            Err(error) => return Err(error),
        }
    }
}

// ---------------------------------------------------------------------------
// 窗口过程
// ---------------------------------------------------------------------------

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xffff) as i16 as i32;
    let y = ((lparam >> 16) & 0xffff) as i16 as i32;
    (x, y)
}

fn work_area() -> RECT {
    let mut rc: RECT = unsafe { zeroed() };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rc as *mut RECT as *mut c_void,
            0,
        )
    };
    if ok == 0 {
        rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    }
    rc
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let app = Box::new(App::new(hwnd));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;
    match msg {
        WM_CREATE => {
            app.on_create();
            0
        }
        WM_PAINT => {
            app.on_paint();
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            app.invalidate();
            0
        }
        WM_TIMER => {
            app.on_timer();
            0
        }
        WM_MOUSEMOVE => {
            app.on_mouse_move(lparam);
            0
        }
        WM_MOUSELEAVE => {
            app.on_mouse_leave();
            0
        }
        WM_LBUTTONDOWN => {
            app.on_lbutton_down(lparam);
            0
        }
        WM_LBUTTONUP => {
            app.on_lbutton_up(lparam);
            0
        }
        WM_MOUSEWHEEL => {
            app.on_mouse_wheel(wparam);
            0
        }
        WM_CAPTURECHANGED => {
            app.on_capture_changed();
            0
        }
        WM_GETMINMAXINFO => {
            app.on_get_minmax(lparam);
            0
        }
        WM_APP_JOB => {
            app.on_job_message(lparam);
            0
        }
        WM_APP_LOG => {
            app.on_log_message(lparam);
            0
        }
        WM_APP_STATUS => {
            app.on_status_message(lparam);
            0
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            app.on_system_theme_change();
            0
        }
        WM_CLOSE => {
            app.shutdown();
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            app.shutdown();
            app.fonts.delete();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = KillTimer(hwnd, TIMER_STATUS);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn apply_dwm(hwnd: HWND, theme: ResolvedTheme) {
    unsafe {
        let dark: i32 = if theme == ResolvedTheme::Dark { 1 } else { 0 };
        let p = &dark as *const i32 as *const c_void;
        let _ = DwmSetWindowAttribute(hwnd, 20, p, size_of::<i32>() as u32);
        let _ = DwmSetWindowAttribute(hwnd, 19, p, size_of::<i32>() as u32);
        let corners: u32 = 2; // DWMWCP_ROUND（Windows 11 生效，旧系统忽略）
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corners as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }
}

fn language_from_args(args: &[std::ffi::OsString]) -> Lang {
    let mut lang = Lang::system();
    let mut i = 0;
    while i < args.len() {
        if args[i].to_string_lossy() == "--lang" && i + 1 < args.len() {
            if let Some(value) = Lang::from_code(&args[i + 1].to_string_lossy()) {
                lang = value;
            }
            i += 2;
            continue;
        }
        if let Some(value) = args[i].to_string_lossy().strip_prefix("--lang=") {
            if let Some(parsed) = Lang::from_code(value) {
                lang = parsed;
            }
        }
        i += 1;
    }
    lang
}

fn show_update_error(message: &str, lang: Lang) {
    let text = wide(message);
    let caption = wide(tr(lang, "更新程序", "Update"));
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// 自更新辅助进程入口：`--apply-update <旧进程 PID> <旧 exe 路径> [--lang zh|en]`。
fn maybe_apply_update() -> Option<i32> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let pos = args
        .iter()
        .position(|arg| arg.to_string_lossy() == "--apply-update")?;
    let lang = language_from_args(&args);
    let outcome = (|| -> Result<(), String> {
        let pid = args
            .get(pos + 1)
            .ok_or_else(|| tr(lang, "缺少旧进程 PID。", "Missing the old process PID.").to_string())?
            .to_string_lossy()
            .parse::<u32>()
            .map_err(|error| {
                format!(
                    "{}: {error}",
                    tr(lang, "PID 无效", "Invalid process ID")
                )
            })?;
        let target = args
            .get(pos + 2)
            .ok_or_else(|| tr(lang, "缺少目标程序路径。", "Missing the target executable path.").to_string())?;
        update::run_apply_update(pid, Path::new(target), lang)
    })();
    match outcome {
        Ok(()) => Some(0),
        Err(error) => {
            show_update_error(&error, lang);
            Some(1)
        }
    }
}

fn main() {
    if let Some(code) = maybe_apply_update() {
        std::process::exit(code);
    }
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let icon = {
            let resource = LoadIconW(hinstance, 1 as *const u16);
            if resource.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                resource
            }
        };
        let class_name = wide(CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: icon,
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let dpi = GetDpiForSystem();
        let scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).clamp(1.0, 3.0) };
        let s = |v: i32| -> i32 { (v as f32 * scale).round() as i32 };
        let mut work = work_area();
        if work.right <= work.left || work.bottom <= work.top {
            work = RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(0),
                bottom: GetSystemMetrics(1),
            };
        }
        let work_w = work.right - work.left;
        let work_h = work.bottom - work.top;
        let mut outer_w = s(1180);
        let mut outer_h = s(790);
        if outer_w > work_w - s(16) {
            outer_w = (work_w - s(16)).max(s(900));
        }
        if outer_h > work_h - s(16) {
            outer_h = (work_h - s(16)).max(s(640));
        }
        let x = work.left + (work_w - outer_w) / 2;
        let y = work.top + (work_h - outer_h) / 2;
        let title = wide(tr(Lang::system(), "剪映导出补丁", "Jianying Export Patch"));
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            outer_w,
            outer_h,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        apply_dwm(hwnd, current_resolved_theme());
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_codes_roundtrip() {
        for mode in [ThemeMode::Auto, ThemeMode::Dark, ThemeMode::Light] {
            assert_eq!(ThemeMode::from_code(mode.code()), Some(mode));
        }
        assert_eq!(ThemeMode::from_code("system"), Some(ThemeMode::Auto));
        assert_eq!(ThemeMode::from_code("bogus"), None);
    }

    #[test]
    fn theme_mode_cycles_all_three() {
        let dark = ThemeMode::Auto.next();
        let light = dark.next();
        let auto = light.next();
        assert_eq!(dark, ThemeMode::Dark);
        assert_eq!(light, ThemeMode::Light);
        assert_eq!(auto, ThemeMode::Auto);
    }

    #[test]
    fn resolved_theme_changes_palette() {
        set_resolved_theme(ResolvedTheme::Dark);
        assert_eq!(col_bg(), DARK_PALETTE.bg);
        assert_eq!(col_primary(), DARK_PALETTE.primary);
        set_resolved_theme(ResolvedTheme::Light);
        assert_eq!(col_bg(), LIGHT_PALETTE.bg);
        assert_eq!(col_primary(), LIGHT_PALETTE.primary);
        assert_ne!(DARK_PALETTE.bg, LIGHT_PALETTE.bg);
        set_resolved_theme(ResolvedTheme::Dark);
    }
}
