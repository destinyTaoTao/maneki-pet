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

pub(crate) fn rgb(value: u32) -> COLORREF {
    COLORREF(value.swap_bytes() >> 8)
}

pub(crate) unsafe fn rounded(dc: HDC, bounds: RECT, radius: i32, fill: u32, line: u32) {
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

pub(crate) unsafe fn label(hwnd: HWND) -> String {
    // 标题、正文与底部按钮可能全部是双码元字符。
    let mut buffer = [0; 1024];
    let len = GetWindowTextW(hwnd, &mut buffer);
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

pub(crate) unsafe fn text(
    dc: HDC,
    bounds: RECT,
    title: &str,
    height: i32,
    weight: i32,
    color: u32,
    align: DRAW_TEXT_FORMAT,
) {
    let flags = if align.contains(DT_WORDBREAK) {
        DT_EDITCONTROL
    } else {
        DT_SINGLELINE | DT_VCENTER
    };
    layout(
        dc,
        bounds,
        title,
        (height, weight, color),
        flags | DT_END_ELLIPSIS | align,
    );
}

pub(crate) unsafe fn text_width(dc: HDC, s: &str, height: i32, weight: i32) -> i32 {
    let bounds = RECT {
        left: 0,
        top: 0,
        right: 4096,
        bottom: 1024,
    };
    layout(
        dc,
        bounds,
        s,
        (height, weight, INK),
        DT_SINGLELINE | DT_CALCRECT,
    )
    .right
}
pub(crate) unsafe fn detail_height(dc: HDC, s: &str, width: i32, height: i32) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let bounds = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: 0,
    };
    layout(
        dc,
        bounds,
        s,
        (height, 400, MUTED),
        DT_WORDBREAK | DT_EDITCONTROL | DT_CALCRECT,
    )
    .bottom
}

unsafe fn layout(
    dc: HDC,
    mut bounds: RECT,
    title: &str,
    (height, weight, color): (i32, i32, u32),
    flags: DRAW_TEXT_FORMAT,
) -> RECT {
    // USER32 即使收到 0 长度也可能读取首字符。空字段不把空 Vec 的悬空指针交给 DrawTextW。
    if title.is_empty()
        || bounds.right <= bounds.left
        || !flags.contains(DT_CALCRECT) && bounds.bottom <= bounds.top
    {
        return RECT::default();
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
        return RECT::default();
    }
    let original = SelectObject(dc, font.into());
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, rgb(color));
    let mut bytes: Vec<_> = title.encode_utf16().collect();
    let len = bytes.len();
    bytes.push(0);
    DrawTextW(dc, &mut bytes[..len], &mut bounds, flags | DT_NOPREFIX);
    let _ = SelectObject(dc, original);
    let _ = DeleteObject(font.into());
    bounds
}

pub(super) unsafe fn background(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut paint);
    let px = |n| scale(n, GetDpiForWindow(hwnd) as i32);
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    let style = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    let quick = style & super::panel::QUICK != 0;
    rounded(dc, r, px(if quick { 26 } else { 16 }), PAPER, 0xc6cfee);
    if quick {
        let _ = EndPaint(hwnd, &paint);
        return;
    }
    let (accent, _) = palette(style);
    rounded(
        dc,
        RECT {
            left: px(16),
            top: px(17),
            right: px(21),
            bottom: px(33),
        },
        px(3),
        accent,
        accent,
    );
    let caption = label(hwnd);
    let (title, page) = caption.split_once('\t').unwrap_or((&caption, ""));
    if !page.is_empty() {
        text(
            dc,
            RECT {
                left: px(113),
                right: r.right - px(113),
                top: r.bottom - px(43),
                bottom: r.bottom - px(11),
            },
            page,
            px(13),
            600,
            MUTED,
            DT_CENTER,
        );
    }
    text(
        dc,
        RECT {
            left: px(30),
            top: 0,
            right: r.right - px(97),
            bottom: px(50),
        },
        title,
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
    let style = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if id >= super::panel::ROW {
        let (accent, soft) = palette(style);
        let quick = style & super::panel::QUICK != 0;
        let title = label(item.hwndItem);
        let enabled = item.itemState.0 & ODS_DISABLED.0 == 0;
        let fill = if !enabled {
            PAPER
        } else if pressed {
            0xdae3fb
        } else if hover {
            soft
        } else if quick {
            PAPER
        } else {
            0xf7f8fc
        };
        let _ = FillRect(dc, &r, HBRUSH(GetStockObject(WHITE_BRUSH).0));
        rounded(
            dc,
            r,
            px(if quick { 15 } else { 10 }),
            fill,
            if focus { accent } else { fill },
        );
        if quick {
            let active = title
                .split_once('\t')
                .is_some_and(|(_, value)| value == crate::text::ON);
            let color = if active { 0xc97a27 } else { accent };
            let face = if active { 0xffefd6 } else { soft };
            glyph(dc, (id - super::panel::ROW) % 64, px, color, face);
            let label = title.split_whitespace().next().unwrap_or_default();
            text(
                dc,
                RECT {
                    top: px(35),
                    bottom: px(59),
                    ..r
                },
                label,
                px(13),
                600,
                if hover || active { color } else { INK },
                DT_CENTER,
            );
            return;
        }
        let (name, note) = title.split_once('\n').unwrap_or((&title, ""));
        let line = RECT {
            left: px(11),
            right: r.right - px(10),
            ..r
        };
        let head = if note.is_empty() {
            line
        } else {
            RECT {
                top: px(4),
                bottom: px(26),
                ..line
            }
        };
        let (main, quota) = name.split_once('\t').unwrap_or((name, ""));
        let tag = if quota.is_empty() {
            0
        } else {
            (text_width(dc, quota.trim(), px(13), 700) + px(9)).clamp(px(28), px(158))
        };
        text(
            dc,
            RECT {
                right: head.right - tag,
                ..head
            },
            main,
            px(13),
            600,
            if hover && enabled { accent } else { INK },
            DT_LEFT,
        );
        text(
            dc,
            RECT {
                left: head.right - tag,
                ..head
            },
            quota.trim(),
            px(13),
            700,
            accent,
            DT_RIGHT,
        );
        text(
            dc,
            RECT {
                top: px(25),
                bottom: r.bottom - px(4),
                ..line
            },
            note,
            px(12),
            400,
            MUTED,
            if r.bottom > px(53) {
                DT_LEFT | DT_WORDBREAK
            } else {
                DT_LEFT
            },
        );
        return;
    }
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

fn palette(style: isize) -> (u32, u32) {
    match style & 3 {
        1 => (0xac423b, 0xffeee9),
        2 => (0x117963, 0xe1f6ea),
        _ => (ACCENT, 0xeaf0ff),
    }
}

// 五枚图标只用 GDI 基本几何，不要求系统安装特定图标字体。
unsafe fn glyph(dc: HDC, id: usize, px: impl Fn(i32) -> i32, accent: u32, tint: u32) {
    let previous = SelectObject(dc, GetStockObject(DC_BRUSH));
    let before = SelectObject(dc, GetStockObject(DC_PEN));
    let _ = SetDCBrushColor(dc, rgb(tint));
    let _ = SetDCPenColor(dc, rgb(tint));
    let _ = Ellipse(dc, px(11), px(3), px(43), px(35));
    let pen = CreatePen(PS_SOLID, px(2), rgb(accent));
    let _ = SelectObject(dc, pen.into());
    let line = |x, y, a, b| {
        let _ = MoveToEx(dc, px(x), px(y), None);
        let _ = LineTo(dc, px(a), px(b));
    };
    match id {
        0 => {
            for y in [13, 19, 25] {
                line(19, y, 22, y);
                line(25, y, 35, y);
            }
        }
        1 => {
            for (x, y) in [(21, 19), (27, 12), (33, 15)] {
                line(x, 26, x, y);
            }
        }
        2 => {
            let _ = RoundRect(dc, px(18), px(12), px(37), px(25), px(7), px(7));
            line(26, 24, 22, 28);
            line(23, 18, 31, 18);
        }
        3 => {
            let _ = Ellipse(dc, px(19), px(11), px(35), px(27));
            let _ = SelectObject(dc, GetStockObject(DC_PEN));
            let _ = Ellipse(dc, px(25), px(7), px(39), px(21));
            let _ = SelectObject(dc, pen.into());
        }
        _ => {
            for (x, y) in [(22, 14), (31, 23)] {
                line(18, y, 36, y);
                let _ = Ellipse(dc, px(x - 3), px(y - 3), px(x + 4), px(y + 4));
            }
        }
    }
    let _ = SelectObject(dc, before);
    let _ = SelectObject(dc, previous);
    let _ = DeleteObject(pen.into());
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
