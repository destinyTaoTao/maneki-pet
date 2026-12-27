use super::{scale, BACK, CLOSE, QUIT};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

const INK: u32 = 0x242b46;
const MUTED: u32 = 0x5d6884;
const ACCENT: u32 = 0x435bb4;
const PAPER: u32 = 0xffffff;

fn rgb(value: u32) -> COLORREF {
    COLORREF(value.swap_bytes() >> 8)
}

unsafe fn rounded(dc: HDC, bounds: RECT, radius: i32, fill: u32, line: u32) {
    let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
    let pen = SelectObject(dc, GetStockObject(DC_PEN));
    let _ = SetDCBrushColor(dc, rgb(fill));
    let _ = SetDCPenColor(dc, rgb(line));
    let _ = RoundRect(
        dc,
        bounds.left,
        bounds.top,
        bounds.right,
        bounds.bottom,
        radius * 2,
        radius * 2,
    );
    let _ = SelectObject(dc, pen);
    let _ = SelectObject(dc, brush);
}

unsafe fn label(hwnd: HWND) -> String {
    let mut buffer = [0; 512];
    let len = GetWindowTextW(hwnd, &mut buffer);
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

unsafe fn text(
    dc: HDC,
    mut bounds: RECT,
    title: &str,
    height: i32,
    weight: i32,
    color: u32,
    align: DRAW_TEXT_FORMAT,
) {
    // USER32 即使收到 0 长度也可能读取首字符。空字段不把空 Vec 的悬空指针交给 DrawTextW。
    if title.is_empty() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    let font = CreateFontW(
        -height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Microsoft YaHei UI"),
    );
    if font.is_invalid() {
        return;
    }
    let original = SelectObject(dc, font.into());
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, rgb(color));
    let mut bytes: Vec<_> = title.encode_utf16().collect();
    let len = bytes.len();
    bytes.push(0);
    DrawTextW(
        dc,
        &mut bytes[..len],
        &mut bounds,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
    );
    let _ = SelectObject(dc, original);
    let _ = DeleteObject(font.into());
}

pub(super) unsafe fn background(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut paint);
    let px = |n| scale(n, GetDpiForWindow(hwnd) as i32);
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    rounded(dc, r, px(16), PAPER, 0xc6cfee);
    rounded(
        dc,
        RECT {
            left: px(16),
            top: px(17),
            right: px(21),
            bottom: px(33),
        },
        px(3),
        ACCENT,
        ACCENT,
    );
    text(
        dc,
        RECT {
            left: px(30),
            top: 0,
            right: px(168),
            bottom: px(50),
        },
        &label(hwnd),
        px(15),
        700,
        INK,
        DT_LEFT,
    );
    let _ = EndPaint(hwnd, &paint);
}

pub(super) unsafe fn button(hwnd: HWND, item: &DRAWITEMSTRUCT) {
    let id = item.CtlID as usize;
    let dc = item.hDC;
    let px = |n| scale(n, GetDpiForWindow(hwnd) as i32);
    let r = item.rcItem;
    let mut cursor = POINT::default();
    let hover = GetCursorPos(&mut cursor).is_ok() && WindowFromPoint(cursor) == item.hwndItem;
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let focus = item.itemState.0 & ODS_FOCUS.0 != 0;
    let flat = matches!(id, BACK | CLOSE | QUIT);
    let fill = if pressed {
        0xd7e1ff
    } else if hover {
        0xe8eeff
    } else if flat {
        PAPER
    } else {
        0xf2f5ff
    };
    let border = if focus { 0x879ce1 } else { fill };
    let _ = FillRect(dc, &r, HBRUSH(GetStockObject(WHITE_BRUSH).0));
    rounded(dc, r, px(10), fill, border);
    if id >= super::FIRST_ROW {
        let title = label(item.hwndItem);
        let mut lines = title.split('\n');
        let name = lines.next().unwrap_or_default();
        let amount = lines.next().unwrap_or_default();
        let note = lines.next().unwrap_or_default();
        let when = lines.next().unwrap_or_default();
        let line = |y, h| RECT {
            left: px(11),
            right: r.right - px(11),
            top: px(y),
            bottom: px(y + h),
        };
        let mut head = line(6, 22);
        let mut value = head;
        if !amount.is_empty() {
            head.right -= px(89);
            value.left = head.right + px(2);
        }
        text(dc, head, name, px(13), 700, INK, DT_LEFT);
        text(dc, value, amount, px(13), 700, ACCENT, DT_RIGHT);
        text(
            dc,
            line(if when.is_empty() { 34 } else { 27 }, 19),
            note,
            px(12),
            400,
            MUTED,
            DT_LEFT,
        );
        text(dc, line(46, 19), when, px(11), 400, MUTED, DT_LEFT);
        return;
    }
    let color = if flat { MUTED } else { ACCENT };
    let size = if id == CLOSE {
        19
    } else if flat {
        12
    } else {
        13
    };
    text(
        dc,
        r,
        &label(item.hwndItem),
        px(size),
        if flat { 400 } else { 600 },
        color,
        DT_CENTER,
    );
}

#[test]
fn draw_loading_and_unauthorized_rows_without_an_amount_or_reset_time() {
    // 在真实用户界面使用的内存 DC 上覆盖空金额和空重置时间。
    unsafe {
        let dc = CreateCompatibleDC(None);
        assert!(!dc.is_invalid());
        let line = RECT {
            left: 0,
            right: 248,
            top: 0,
            bottom: 22,
        };
        for title in ["Claude Code", "", "尚未授权", "", "读取中…"] {
            text(dc, line, title, 12, 400, INK, DT_LEFT);
        }
        assert!(DeleteDC(dc).as_bool());
    }
}
