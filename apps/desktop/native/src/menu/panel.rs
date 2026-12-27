//! 临时工具窗只承载当前页的控件。按钮 ID 同时包含页面版本和行号。
use super::*;
use crate::motion::Point;
use serde::Deserialize;
use serde_json::{json, Value};
use windows::Win32::UI::Controls::{EM_LIMITTEXT, EM_SETCUEBANNER};

const PREV: usize = 10;
const NEXT: usize = 11;
const FIELD: usize = 12;
pub(super) const ROW: usize = 512;
pub(super) const QUICK: isize = 0x10;

#[derive(Deserialize)]
pub struct Item {
    label: String,
    detail: String,
    enabled: bool,
}

#[derive(Deserialize)]
pub struct Edit {
    hint: String,
    secret: bool,
    max: usize,
}

#[derive(Deserialize)]
pub struct Content {
    rev: u64,
    #[serde(default, rename = "keepPage")]
    keep_page: bool,
    #[serde(default)]
    quick: bool,
    title: String,
    back: bool,
    rows: Vec<Item>,
    edit: Option<Edit>,
}

#[derive(Clone, Copy, Default)]
struct Slots {
    rev: u64,
    offset: usize,
    visible: usize,
}
impl Slots {
    fn caption(self, title: &str, count: usize, size: usize) -> String {
        // 窗口名称保留完整的可访问文本，绘制时将页码移到底部的翻页区。
        let title = title.replace('\t', " ");
        if count > size {
            format!(
                "{title}\t{}/{}",
                self.offset / size + 1,
                count.div_ceil(size)
            )
        } else {
            title
        }
    }

    fn presented(self) -> Value {
        json!({"action":"presented","rev":self.rev,"offset":self.offset,"count":self.visible})
    }

    fn id(self, index: usize) -> usize {
        ROW + (self.rev % 1000) as usize * 64 + index
    }
    fn lookup(self, id: usize) -> Option<usize> {
        let index = id.checked_sub(self.id(0))?;
        (self.offset..self.offset + self.visible)
            .contains(&index)
            .then_some(index)
    }
}

pub(crate) fn anchor(pet: RECT, work: RECT, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let centered = (pet.left + pet.right - w) / 2;
    let cx = centered.clamp(work.left, (work.right - w).max(work.left));
    if pet.top - h - gap >= work.top {
        return (cx, pet.top - h - gap);
    }
    if pet.bottom + gap + h <= work.bottom {
        return (cx, pet.bottom + gap);
    }
    let y = ((pet.top + pet.bottom - h) / 2).clamp(work.top, (work.bottom - h).max(work.top));
    if pet.right + gap + w <= work.right {
        return (pet.right + gap, y);
    }
    if pet.left - gap - w >= work.left {
        return (pet.left - w - gap, y);
    }
    (
        cx,
        if pet.top - work.top >= work.bottom - pet.bottom {
            work.top
        } else {
            (work.bottom - h).max(work.top)
        },
    )
}

pub(crate) fn place(
    hwnd: HWND,
    pet: RECT,
    work: RECT,
    w: i32,
    h: i32,
    dpi: i32,
    radius: i32,
) -> Result<()> {
    let (x, y) = anchor(pet, work, w, h, scale(4, dpi));
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
        )?;
        let radius = scale(2 * radius, dpi);
        let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius);
        if region.is_invalid() || SetWindowRgn(hwnd, Some(region), false) == 0 {
            if !region.is_invalid() {
                let _ = DeleteObject(region.into());
            }
            return Err(windows::core::Error::from_thread());
        }
    }
    Ok(())
}

struct Font(HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

pub struct Panel {
    ui: Menu,
    content: Content,
    slots: Slots,
    size: usize,
    font: Option<Font>,
    edit: Option<HWND>,
}

impl Panel {
    pub fn new(pet: &win::Pet, character: &str, content: Content) -> Result<Self> {
        let ui = Menu::create(pet, character, false)?;
        let mut panel = Self {
            ui,
            content,
            slots: Slots::default(),
            size: 1,
            font: None,
            edit: None,
        };
        panel.layout(None)?;
        unsafe {
            let hwnd = panel.ui.hwnd;
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            panel.ui.focus_first();
        }
        Ok(panel)
    }

    pub fn id(&self) -> isize {
        self.ui.id()
    }

    pub fn presented(&self) -> Value {
        self.slots.presented()
    }

    pub fn replace(&mut self, content: Content, character: &str) -> Result<()> {
        let focus = unsafe { GetFocus() };
        let index = self
            .ui
            .controls
            .iter()
            .find(|(_, hwnd)| *hwnd == focus)
            .and_then(|(id, _)| self.slots.lookup(*id));
        let same = (content.keep_page || self.content.title == content.title)
            && self.content.edit.is_none()
            && content.edit.is_none();
        if !same {
            self.slots.offset = 0;
        }
        self.content = content;
        self.ui.character = CHARACTERS
            .iter()
            .position(|c| *c == character)
            .unwrap_or_default();
        self.layout(if same { index } else { None })
    }

    fn field(&mut self, edit: &Edit, dpi: i32, width: i32) -> Result<()> {
        let px = |n| scale(n, dpi);
        let hwnd = self.ui.hwnd;
        let mut style =
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        if edit.secret {
            style |= WINDOW_STYLE(ES_PASSWORD as u32);
        }
        unsafe {
            let handle = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                style,
                px(16),
                px(47),
                px(width - 32),
                px(30),
                Some(hwnd),
                Some(HMENU(FIELD as *mut _)),
                None,
                None,
            )?;
            let font = Font(CreateFontW(
                -px(14),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            ));
            SendMessageW(
                handle,
                WM_SETFONT,
                Some(WPARAM(font.0 .0 as usize)),
                Some(LPARAM(1)),
            );
            SendMessageW(
                handle,
                EM_LIMITTEXT,
                Some(WPARAM(edit.max.clamp(1, 512))),
                None,
            );
            let hint = HSTRING::from(&edit.hint);
            SendMessageW(
                handle,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(hint.as_ptr() as isize)),
            );
            self.ui.controls.push((FIELD, handle));
            self.edit = Some(handle);
            self.font = Some(font);
        }
        Ok(())
    }

    fn layout(&mut self, focus: Option<usize>) -> Result<()> {
        let rect = win::rect(self.ui.pet)?;
        let work = win::monitor(Some(Point {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        }))?
        .rcWork;
        let dpi = unsafe { GetDpiForWindow(self.ui.pet) }.max(96) as i32;
        let px = |n| scale(n, dpi);
        let count = self.content.rows.len().min(64);
        let quick =
            self.content.quick && count == 5 && !self.content.back && self.content.edit.is_none();
        let width = if quick { 300 } else { 296 };
        let field = self.content.edit.is_some();
        let header = if field { 86 } else { 48 };
        let detail = self.content.rows.iter().any(|r| !r.detail.is_empty());
        // 先量字再分页。提示、会话摘要和确认说明要能折行，空白行保持紧凑。
        let dc = unsafe { GetDC(Some(self.ui.hwnd)) };
        let heights: Vec<i32> = self
            .content
            .rows
            .iter()
            .take(count)
            .map(|row| {
                let h = unsafe { paint::detail_height(dc, &row.detail, px(width - 42), px(12)) };
                if h == 0 {
                    39
                } else {
                    (34 + (h * 96 + dpi - 1) / dpi).clamp(55, 124)
                }
            })
            .collect();
        unsafe {
            ReleaseDC(Some(self.ui.hwnd), dc);
        }
        let row_height = heights.iter().copied().max().unwrap_or(39);
        let limit = ((work.bottom - work.top) * 96 / dpi - header - 50) / row_height;
        self.size = if quick {
            5
        } else {
            (limit.clamp(1, if detail { 5 } else { 7 })) as usize
        };
        self.slots.offset = self.slots.offset.min(count.saturating_sub(1)) / self.size * self.size;
        self.slots.visible = (count - self.slots.offset).min(self.size);
        self.slots.rev = self.content.rev;
        let paged = count > self.size;
        let height = if quick {
            78
        } else {
            header
                + heights
                    .iter()
                    .skip(self.slots.offset)
                    .take(self.slots.visible)
                    .sum::<i32>()
                + if paged { 48 } else { 9 }
        };
        let hwnd = self.ui.hwnd;
        unsafe {
            self.ui.hover = HWND::default();
            for (_, child) in self.ui.controls.drain(..) {
                DestroyWindow(child)?;
            }
            self.edit = None;
            self.font = None;
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                self.ui.character as isize | if quick { QUICK } else { 0 },
            );
            let title = self.slots.caption(&self.content.title, count, self.size);
            SetWindowTextW(hwnd, &HSTRING::from(title))?;
        }
        place(
            hwnd,
            rect,
            work,
            px(width),
            px(height),
            dpi,
            if quick { 26 } else { 17 },
        )?;
        if let Some(edit) = self.content.edit.take() {
            self.field(&edit, dpi, width)?;
            self.content.edit = Some(edit);
        }
        let mut target = None;
        let mut row_top = header;
        for i in 0..self.slots.visible {
            let index = self.slots.offset + i;
            let row = &self.content.rows[index];
            let id = self.slots.id(index);
            if quick {
                self.ui.add(id, &row.label, 9 + 57 * i as i32, 8, 54, 62)?;
            } else {
                let label = format!("{}\n{}", row.label, row.detail);
                self.ui
                    .add(id, &label, 10, row_top, width - 20, heights[index] - 4)?;
                row_top += heights[index];
            }
            if let Some(&(_, child)) = self.ui.controls.last() {
                if !row.enabled {
                    unsafe {
                        let _ = EnableWindow(child, false);
                    }
                } else if Some(index) == focus {
                    target = Some(child);
                }
            }
        }
        if !quick {
            if paged {
                let y = height - 43;
                if self.slots.offset > 0 {
                    self.ui.add(PREV, text::PREVIOUS_PAGE, 13, y, 99, 32)?;
                }
                if self.slots.offset + self.slots.visible < count {
                    self.ui.add(NEXT, text::NEXT_PAGE, width - 112, y, 99, 32)?;
                }
            }
            if self.content.back {
                self.ui.add(BACK, text::BACK, width - 94, 9, 48, 30)?;
            }
            self.ui.add(CLOSE, text::CLOSE, width - 44, 9, 33, 30)?;
        }
        unsafe {
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
            let next = target.or_else(|| {
                self.ui
                    .controls
                    .iter()
                    .map(|c| c.1)
                    .find(|h| IsWindowEnabled(*h).as_bool())
            });
            if let Some(next) = next {
                let _ = SetFocus(Some(next));
            }
        }
        Ok(())
    }
    pub fn route(&mut self, msg: &MSG) -> bool {
        unsafe {
            if msg.hwnd != self.ui.hwnd && !IsChild(self.ui.hwnd, msg.hwnd).as_bool() {
                return false;
            }
            if msg.message == WM_MOUSEWHEEL {
                notify(
                    self.ui.hwnd,
                    win::MENU,
                    if (msg.wParam.0 >> 16) as i16 > 0 {
                        PREV
                    } else {
                        NEXT
                    },
                );
                return true;
            }
            if msg.message == WM_KEYDOWN {
                let key = VIRTUAL_KEY(msg.wParam.0 as u16);
                if self.edit == Some(msg.hwnd) && key == VK_RETURN {
                    notify(self.ui.hwnd, win::MENU, self.slots.id(0));
                    return true;
                }
                if key == VK_NEXT || key == VK_PRIOR {
                    notify(
                        self.ui.hwnd,
                        win::MENU,
                        if key == VK_NEXT { NEXT } else { PREV },
                    );
                    return true;
                }
                if self.edit == Some(msg.hwnd) && matches!(key, VK_UP | VK_DOWN) {
                    return false;
                }
            }
        }
        self.ui.route(msg)
    }

    pub fn select(&mut self, id: usize) -> Result<Option<Value>> {
        match id {
            PREV | NEXT => {
                let previous = self.slots.offset;
                if id == PREV {
                    self.slots.offset = previous.saturating_sub(self.size);
                } else if previous + self.size < self.content.rows.len() {
                    self.slots.offset += self.size;
                }
                if previous != self.slots.offset {
                    self.layout(None)?;
                    return Ok(Some(self.presented()));
                }
                Ok(None)
            }
            BACK => Ok(Some(json!({"action":"back"}))),
            CLOSE => Ok(Some(json!({"action":"close"}))),
            _ => {
                let Some(index) = self.slots.lookup(id) else {
                    return Ok(None);
                };
                if !self.content.rows[index].enabled {
                    return Ok(None);
                }
                let mut data = json!({"action":"choose","rev":self.content.rev,"index":index});
                if let Some(edit) = self.edit {
                    let mut text = [0u16; 513];
                    let count = unsafe { GetWindowTextW(edit, &mut text) }.max(0) as usize;
                    if let Ok(input) = String::from_utf16(&text[..count]) {
                        data["input"] = Value::String(input);
                    }
                    text.fill(0);
                    if self.content.edit.as_ref().is_some_and(|e| e.secret) {
                        unsafe {
                            SetWindowTextW(edit, w!(""))?;
                        }
                    }
                }
                Ok(Some(data))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popups_fit_negative_monitors_and_do_not_cover_the_pet_if_a_side_is_free() {
        let work = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 810,
        };
        let pet = RECT {
            left: -520,
            top: 290,
            right: -184,
            bottom: 626,
        };
        let (x, y) = anchor(pet, work, 438, 502, 8);
        assert!(x >= work.left && x + 438 <= pet.left);
        assert!(y >= 0 && y + 502 <= work.bottom);
        let (x, y) = anchor(pet, work, 438, 128, 8);
        assert!(x + 438 <= work.right && y + 128 <= pet.top);
    }

    #[test]
    fn page_number_has_its_own_space_even_when_the_title_is_long() {
        let slots = Slots {
            rev: 2,
            offset: 5,
            visible: 5,
        };
        let title = "进度 · 10 待答 · 3 进行中";
        let label = slots.caption(title, 13, 5);
        assert_eq!(label.split_once('\t'), Some((title, "2/3")));
        assert_eq!(Slots::default().caption("日常", 5, 5), "日常");
        // 项目名称可能含空格，不允许用户文本伪造内部页码。
        assert!(!Slots::default()
            .caption("文档   3/5\t3/5", 2, 5)
            .contains('\t'));
    }

    #[test]
    fn only_rows_visible_for_the_current_revision_are_actionable() {
        let slots = Slots {
            rev: 41,
            offset: 5,
            visible: 3,
        };
        let id = slots.id(6);
        assert_eq!(
            slots.presented(),
            json!({"action":"presented","rev":41,"offset":5,"count":3})
        );
        assert_eq!(slots.lookup(id), Some(6));
        assert_eq!(slots.lookup(slots.id(4)), None);
        assert_eq!(slots.lookup(slots.id(8)), None);
        assert_eq!(Slots { rev: 42, ..slots }.lookup(id), None);
    }
}
