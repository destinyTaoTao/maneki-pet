//! Windows 桌面与独立预览共用同一个 Win32 播放器。
pub mod atlas;
pub mod desktop;
mod menu;
mod motion;
mod player;
mod text;
mod usage;
mod viewer;
mod win;

use crate::atlas::Request;
use player::CHARACTERS;
use windows::core::Result;
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::UI::WindowsAndMessaging::*;

fn start() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut character = CHARACTERS[0].to_string();
    let mut roam = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--character" => {
                character = args
                    .next()
                    .filter(|v| CHARACTERS.contains(&v.as_str()))
                    .ok_or(E_INVALIDARG)?
            }
            "--roam" => roam = true,
            _ => return Err(E_INVALIDARG.into()),
        }
    }
    let root = std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.parent().map(|p| {
                p.join(if cfg!(feature = "vp9") {
                    "vp9"
                } else {
                    "atlas"
                })
            })
        })
        .ok_or(E_INVALIDARG)?;
    let pet = win::Pet::create()?;
    let key = Request::new(&character, "idle", win::edge(pet.0), false);
    let player = player::Player::new(&root, key);
    viewer::Viewer::open(pet, player, roam)?.run()
}

pub fn preview() -> std::process::ExitCode {
    if start().is_err() {
        unsafe {
            let _ = MessageBoxW(None, text::START_FAILED, text::TITLE, MB_OK | MB_ICONERROR);
        }
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
