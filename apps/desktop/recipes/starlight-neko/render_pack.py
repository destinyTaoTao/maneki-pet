"""使用星夜小招高清透明立绘离线渲染 30fps VP9-alpha 视频 + 10fps WebP 精灵图动作包。

候选包和头像写入 renders/starlight-neko 下的新目录，验收指纹后再人工晋升。

用法：
  uv run --with pillow --with numpy --with scipy python apps/desktop/recipes/starlight-neko/render_pack.py
"""

from __future__ import annotations

import hashlib
import json
import math
import shutil
import subprocess
import tempfile
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw
from scipy import ndimage

REPO_ROOT = Path(__file__).resolve().parents[4]
SPRITES_DIR = REPO_ROOT / "renders" / "starlight-neko" / "sprites"
OUTPUT_DIR = SPRITES_DIR.parent
QA_DIR = OUTPUT_DIR / "qa"

PACK_ID = "starlight-neko"
PACK_NAME = "星夜小招"
PACK_VERSION = "1.0.0"

MASTER_SIZE = 768
VIDEO_SIZE = 384
SPRITE_SIZE = 192
FPS = 30
STRIDE = 3  # 精灵图 10fps

# 与内置三只动物保持相同的 7 状态 + 16 动作全量覆盖与时长节奏
STATES = {
    "idle": 36,
    "thinking": 25,
    "working": 25,
    "waiting": 25,
    "celebrating": 21,
    "error": 24,
    "sleeping": 36,
}

ACTIONS = {
    "wave": 18,
    "click-response": 15,
    "nose-boop": 15,
    "stretch": 20,
    "knead": 20,
    "rub-face": 18,
    "scratch-ear": 18,
    "head-tilt": 16,
    "look-around": 20,
    "clap": 16,
    "jump": 15,
    "dance": 20,
    "spin": 16,
    "yawn": 20,
    "bow": 18,
    "finger-heart": 18,
}

PET_STATES = ["idle", "thinking", "working", "waiting_input", "celebrating", "error", "sleeping"]

# 预计算 384×384 输出网格映射到 768×768 母版的基准坐标，显著提速逐帧插值。
_GRID_1D = (np.arange(VIDEO_SIZE, dtype=np.float32) + 0.5) * (MASTER_SIZE / VIDEO_SIZE) - 0.5
_BASE_Y, _BASE_X = np.meshgrid(_GRID_1D, _GRID_1D, indexing="ij")

GROUND_Y = 706.0
CENTER_X = 384.0
NECK_Y = 385.0

# 预计算平滑解剖权重（在 768×768 坐标系）
def _smoothstep(edge0: float, edge1: float, x: np.ndarray) -> np.ndarray:
    t = np.clip((x - edge0) / (edge1 - edge0), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


_HEAD_W = 1.0 - _smoothstep(340.0, 445.0, _BASE_Y)
_TORSO_H = np.clip((GROUND_Y - _BASE_Y) / 620.0, 0.0, 1.15)
_TAIL_W = _smoothstep(455.0, 520.0, _BASE_X) * _smoothstep(300.0, 390.0, _BASE_Y) * (
    1.0 - _smoothstep(540.0, 620.0, _BASE_Y)
)
_EAR_L_W = (1.0 - _smoothstep(160.0, 235.0, _BASE_Y)) * (1.0 - _smoothstep(335.0, 390.0, _BASE_X))
_EAR_R_W = (1.0 - _smoothstep(155.0, 230.0, _BASE_Y)) * _smoothstep(380.0, 445.0, _BASE_X)
_HAIR_W = _smoothstep(230.0, 310.0, _BASE_Y) * (1.0 - _smoothstep(375.0, 435.0, _BASE_Y)) * _smoothstep(
    60.0, 125.0, np.abs(_BASE_X - CENTER_X)
)


def load_premultiplied(name: str) -> np.ndarray:
    """加载 768×768 透明立绘并转为预乘 RGBA float32，杜绝缩放/扭曲边缘发黑。"""
    img = Image.open(SPRITES_DIR / f"{name}.png").convert("RGBA")
    arr = np.asarray(img, dtype=np.float32) / 255.0
    pm = arr.copy()
    pm[:, :, :3] *= pm[:, :, 3:4]
    return pm


def warp_sprite(
    pm: np.ndarray,
    *,
    tx: float = 0.0,
    ty: float = 0.0,
    sx: float = 1.0,
    sy: float = 1.0,
    body_deg: float = 0.0,
    head_deg: float = 0.0,
    breath: float = 0.0,
    tail_wag: float = 0.0,
    tail_phase: float = 0.0,
    ear_perk: float = 0.0,
    hair_sway: float = 0.0,
    pivot_y: float = GROUND_Y,
    flip_x: bool = False,
) -> np.ndarray:
    """使用连续 2D 弹性网格变换 + 预乘双线性插值渲染单帧 384×384 预乘 RGBA。"""
    x = _BASE_X - tx
    y = _BASE_Y - ty

    # 1. 全局缩放（以脚底/坐底为锚点，实现自然蹲起/跳跃拉伸而不浮脚）
    dx = (x - CENTER_X) / max(abs(sx), 0.04)
    if flip_x:
        dx = -dx
    dy = (y - pivot_y) / max(abs(sy), 0.04)
    x = CENTER_X + dx
    y = pivot_y + dy

    # 2. 身体整体轻摆（绕脚底 pivot_y 旋转）
    if abs(body_deg) > 1e-4:
        rad = math.radians(-body_deg)
        ca, sa = math.cos(rad), math.sin(rad)
        rx = x - CENTER_X
        ry = y - pivot_y
        x = CENTER_X + rx * ca - ry * sa
        y = pivot_y + rx * sa + ry * ca

    # 3. 呼吸起伏（脚底不动，胸腹与肩颈随正弦柔和舒张）
    if abs(breath) > 1e-4:
        y = y - breath * 8.5 * _TORSO_H
        x = x - breath * 0.012 * (x - CENTER_X) * _TORSO_H

    # 4. 头部独立轻微歪头（绕颈部软枢轴平稳过渡，类似 Live2D 头部 Z 轴）
    if abs(head_deg) > 1e-4:
        rad = math.radians(-head_deg) * _HEAD_W
        ca = np.cos(rad)
        sa = np.sin(rad)
        rx = x - CENTER_X
        ry = y - NECK_Y
        x = CENTER_X + rx * ca - ry * sa
        y = NECK_Y + rx * sa + ry * ca

    # 5. 猫耳俏皮抖动
    if abs(ear_perk) > 1e-4:
        y = y - ear_perk * 8.0 * (_EAR_L_W + _EAR_R_W)
        x = x + ear_perk * 4.5 * (_EAR_L_W - _EAR_R_W)

    # 6. 发梢延迟微摆
    if abs(hair_sway) > 1e-4:
        x = x - hair_sway * 7.0 * _HAIR_W

    # 7. 右侧星空猫尾行波摆动（尾巴尖振幅最大、根部自然衔接）
    if abs(tail_wag) > 1e-4:
        dist_tail = np.maximum(0.0, _BASE_X - 455.0)
        wave = np.sin(tail_phase - dist_tail * 0.018)
        amp = np.clip(dist_tail / 130.0, 0.0, 1.35)
        y = y - tail_wag * 14.0 * amp * wave * _TAIL_W
        x = x - tail_wag * 3.5 * amp * np.cos(tail_phase - dist_tail * 0.018) * _TAIL_W

    out = np.empty((VIDEO_SIZE, VIDEO_SIZE, 4), dtype=np.float32)
    for ch in range(4):
        out[:, :, ch] = ndimage.map_coordinates(
            pm[:, :, ch], [y, x], order=1, mode="constant", cval=0.0
        )
    return out


def pm_to_pil(pm: np.ndarray) -> Image.Image:
    """将预乘 float32 RGBA 还原为直通 uint8 RGBA Image，透明区 RGB 严格清零。"""
    a = np.clip(pm[:, :, 3], 0.0, 1.0)
    rgb = np.zeros_like(pm[:, :, :3])
    nz = a > 1e-4
    rgb[nz] = np.clip(pm[:, :, :3][nz] / a[nz, None], 0.0, 1.0)
    rgba = np.dstack([
        np.round(rgb * 255.0).astype(np.uint8),
        np.round(a * 255.0).astype(np.uint8),
    ])
    return Image.fromarray(rgba, mode="RGBA")


def _draw_four_point_star(
    draw: ImageDraw.ImageDraw, cx: float, cy: float, r: float, color: tuple[int, int, int, int]
) -> None:
    if r < 1.5 or color[3] <= 2:
        return
    inner = r * 0.28
    pts = [
        (cx, cy - r),
        (cx + inner, cy - inner),
        (cx + r, cy),
        (cx + inner, cy + inner),
        (cx, cy + r),
        (cx - inner, cy + inner),
        (cx - r, cy),
        (cx - inner, cy - inner),
    ]
    # 柔和外辉光
    glow_a = max(0, int(color[3] * 0.26))
    if glow_a > 4:
        gr = r * 1.15
        draw.ellipse([cx - gr, cy - gr, cx + gr, cy + gr], fill=(color[0], color[1], color[2], glow_a))
    draw.polygon(pts, fill=color)
    # 中心亮白星核
    cr = r * 0.32
    draw.ellipse([cx - cr, cy - cr, cx + cr, cy + cr], fill=(255, 255, 250, color[3]))


def _draw_heart(
    draw: ImageDraw.ImageDraw, cx: float, cy: float, size: float, color: tuple[int, int, int, int]
) -> None:
    if size < 2.0 or color[3] <= 2:
        return
    pts = []
    for k in range(36):
        ang = 2.0 * math.pi * k / 36.0
        hx = 16.0 * (math.sin(ang) ** 3)
        hy = -(
            13.0 * math.cos(ang)
            - 5.0 * math.cos(2 * ang)
            - 2.0 * math.cos(3 * ang)
            - math.cos(4 * ang)
        )
        pts.append((cx + hx * size / 17.0, cy + hy * size / 17.0))
    draw.polygon(pts, fill=color)
    # 高光小白点
    hl_a = int(color[3] * 0.8)
    draw.ellipse(
        [cx - size * 0.48, cy - size * 0.42, cx - size * 0.16, cy - size * 0.14],
        fill=(255, 245, 248, hl_a),
    )


def _draw_music_note(
    draw: ImageDraw.ImageDraw, cx: float, cy: float, s: float, color: tuple[int, int, int, int]
) -> None:
    if s < 2.0 or color[3] <= 2:
        return
    # 音符符头 + 符干 + 音尾
    draw.ellipse([cx - s * 0.55, cy + s * 0.1, cx + s * 0.15, cy + s * 0.65], fill=color)
    draw.line([(cx + s * 0.08, cy + s * 0.35), (cx + s * 0.08, cy - s * 0.85)], fill=color, width=max(2, round(s * 0.18)))
    draw.polygon(
        [
            (cx + s * 0.05, cy - s * 0.85),
            (cx + s * 0.72, cy - s * 0.55),
            (cx + s * 0.68, cy - s * 0.22),
            (cx + s * 0.05, cy - s * 0.48),
        ],
        fill=color,
    )


def _draw_sweatdrop(
    draw: ImageDraw.ImageDraw, cx: float, cy: float, s: float, alpha: int
) -> None:
    if alpha <= 2:
        return
    pts = [
        (cx, cy - s * 1.1),
        (cx + s * 0.52, cy + s * 0.15),
        (cx + s * 0.45, cy + s * 0.62),
        (cx, cy + s * 0.82),
        (cx - s * 0.45, cy + s * 0.62),
        (cx - s * 0.52, cy + s * 0.15),
    ]
    draw.polygon(pts, fill=(132, 206, 255, alpha), outline=(72, 118, 178, alpha))
    draw.ellipse([cx - s * 0.2, cy + s * 0.05, cx + s * 0.06, cy + s * 0.42], fill=(240, 252, 255, alpha))


def _draw_zzz(
    draw: ImageDraw.ImageDraw, cx: float, cy: float, s: float, color: tuple[int, int, int, int]
) -> None:
    if alpha := color[3]:
        if alpha <= 2:
            return
        w = max(2, round(s * 0.22))
        pts = [
            (cx - s * 0.5, cy - s * 0.52),
            (cx + s * 0.5, cy - s * 0.52),
            (cx - s * 0.5, cy + s * 0.52),
            (cx + s * 0.5, cy + s * 0.52),
        ]
        # 深靛轻描边提高亮桌面可读性
        outline_c = (48, 56, 94, int(alpha * 0.65))
        draw.line(pts, fill=outline_c, width=w + 4, joint="curve")
        draw.line(pts, fill=color, width=w, joint="curve")


def render_fx_layer(clip: str, t: float) -> Image.Image | None:
    """在 768×768 超采样层绘制精致 2D 二次元特效装饰，再高质量缩回 384×384。"""
    ov = Image.new("RGBA", (MASTER_SIZE, MASTER_SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(ov)
    has_fx = False

    tau = 2.0 * math.pi

    if clip in ("idle", "stretch", "bow"):
        has_fx = True
        stars = [
            (188, 224, 15.0, 0.0, (255, 219, 108)),
            (584, 198, 12.5, 0.35, (152, 178, 255)),
            (562, 340, 10.5, 0.68, (255, 232, 148)),
        ]
        for sx, sy, sr, ph, rgb in stars:
            pulse = 0.5 + 0.5 * math.sin(tau * (t + ph))
            a = int(60 + 185 * (pulse ** 1.4))
            _draw_four_point_star(draw, sx, sy - 6.0 * math.sin(tau * (t + ph)), sr * (0.72 + 0.32 * pulse), (*rgb, a))

    elif clip == "working":
        has_fx = True
        # 柔和冰蓝屏幕呼吸反光 + 轻飘代码星火
        glow_pulse = 0.5 + 0.5 * math.sin(tau * 2.0 * t)
        ga = int(28 + 26 * glow_pulse)
        draw.ellipse([205, 420, 410, 565], fill=(138, 198, 255, ga))
        for i, (bx, by, ph, rgb) in enumerate([
            (212, 435, 0.0, (142, 206, 255)),
            (264, 398, 0.33, (255, 222, 122)),
            (564, 295, 0.66, (164, 186, 255)),
        ]):
            u = (t + ph) % 1.0
            a = int(225 * math.sin(math.pi * u))
            _draw_four_point_star(draw, bx + 8.0 * math.sin(tau * u), by - 36.0 * u, 11.5 * (0.7 + 0.3 * math.sin(math.pi * u)), (*rgb, a))

    elif clip in ("thinking", "head-tilt", "look-around"):
        has_fx = True
        bob = 7.0 * math.sin(tau * t)
        # 右上方柔和星蓝思考泡泡 + 精致小星问号感
        for bx, by, br, ph in [(532, 245, 7.0, 0.0), (556, 214, 10.5, 0.2), (584, 174, 15.0, 0.4)]:
            dy = 5.0 * math.sin(tau * (t + ph))
            draw.ellipse(
                [bx - br, by + dy - br, bx + br, by + dy + br],
                fill=(242, 246, 255, 225),
                outline=(108, 128, 198, 225),
                width=3,
            )
        _draw_four_point_star(draw, 584, 174 + bob * 0.6, 9.5, (255, 212, 92, 240))
        _draw_four_point_star(draw, 204, 212 - bob * 0.5, 11.0, (152, 178, 255, 205))

    elif clip in ("waiting", "wave", "click-response"):
        has_fx = True
        # 招手呼唤金光弧纹 + 明亮四角星
        pulse = 0.5 + 0.5 * math.sin(tau * 2.0 * t)
        for k, (sx, sy, sr, rgb) in enumerate([
            (156, 232, 18.0, (255, 214, 88)),
            (194, 168, 12.5, (255, 150, 132)),
            (586, 212, 15.0, (148, 178, 255)),
        ]):
            p = 0.5 + 0.5 * math.sin(tau * (2.0 * t + k * 0.3))
            _draw_four_point_star(draw, sx, sy - 7.0 * p, sr * (0.75 + 0.35 * p), (*rgb, int(115 + 140 * p)))
        if clip == "waiting":
            # 右上方小巧醒目的金色感叹星标（一眼看出有 Agent 在等你）
            ex, ey = 588, 156 - 10.0 * pulse
            draw.rounded_rectangle([ex - 8, ey - 32, ex + 8, ey + 6], radius=7, fill=(255, 210, 82, 245), outline=(146, 84, 34, 230), width=3)
            draw.ellipse([ex - 8, ey + 14, ex + 8, ey + 30], fill=(255, 210, 82, 245), outline=(146, 84, 34, 230), width=3)

    elif clip in ("celebrating", "clap", "jump", "spin"):
        has_fx = True
        burst = [
            (158, 210, 19.0, 0.0, (255, 216, 88)),
            (204, 138, 13.0, 0.25, (148, 184, 255)),
            (598, 198, 18.0, 0.5, (255, 146, 166)),
            (552, 128, 13.5, 0.75, (255, 224, 112)),
            (178, 360, 11.0, 0.4, (164, 206, 255)),
            (594, 348, 11.5, 0.85, (255, 216, 102)),
        ]
        for sx, sy, sr, ph, rgb in burst:
            u = (t + ph) % 1.0
            scale = 0.65 + 0.55 * math.sin(math.pi * u)
            a = int(95 + 160 * math.sin(math.pi * u))
            _draw_four_point_star(draw, sx, sy - 18.0 * math.sin(math.pi * u), sr * scale, (*rgb, a))

    elif clip == "error":
        has_fx = True
        # 经典二次元晶莹小汗滴 + 左上小警示颤纹
        u = t % 1.0
        drop_a = int(235 * min(1.0, math.sin(math.pi * u) * 1.45))
        _draw_sweatdrop(draw, 548, 208 + 26.0 * u, 16.0, drop_a)
        # 柔和珊瑚红小焦急符号
        sh = 4.0 * math.sin(tau * 4.0 * t)
        draw.line([(186 + sh, 178), (206 + sh, 206)], fill=(238, 106, 108, 225), width=7)
        draw.line([(212 + sh, 168), (222 + sh, 200)], fill=(238, 106, 108, 225), width=7)

    elif clip in ("sleeping", "yawn"):
        has_fx = True
        for i, (bx, by, bs, ph) in enumerate([
            (536, 336, 17.0, 0.0),
            (576, 276, 23.0, 0.34),
            (614, 214, 28.0, 0.68),
        ]):
            u = (t + ph) % 1.0
            a = int(235 * (math.sin(math.pi * u) ** 0.85))
            dx = 12.0 * math.sin(tau * u + i)
            dy = -42.0 * u
            _draw_zzz(draw, bx + dx, by + dy, bs * (0.82 + 0.24 * u), (255, 224, 130, a))

    elif clip in ("finger-heart", "nose-boop", "rub-face", "knead"):
        has_fx = True
        hearts = [
            (186, 250, 17.0, 0.0, (255, 122, 152)),
            (578, 232, 19.0, 0.33, (255, 146, 174)),
            (224, 176, 12.5, 0.66, (255, 186, 128)),
        ]
        for hx, hy, hs, ph, rgb in hearts:
            u = (t + ph) % 1.0
            a = int(240 * math.sin(math.pi * u))
            _draw_heart(draw, hx + 10.0 * math.sin(tau * u), hy - 42.0 * u, hs * (0.78 + 0.32 * math.sin(math.pi * u)), (*rgb, a))
        _draw_four_point_star(draw, 548, 162, 11.5, (255, 224, 118, int(130 + 115 * abs(math.sin(tau * t)))))

    elif clip == "dance":
        has_fx = True
        notes = [
            (174, 240, 22.0, 0.0, (255, 210, 88)),
            (586, 215, 24.0, 0.5, (132, 172, 255)),
            (218, 168, 17.0, 0.25, (255, 138, 168)),
        ]
        for nx, ny, ns, ph, rgb in notes:
            u = (t + ph) % 1.0
            a = int(235 * math.sin(math.pi * u))
            _draw_music_note(draw, nx + 14.0 * math.sin(tau * u), ny - 36.0 * u, ns, (*rgb, a))

    elif clip == "scratch-ear":
        has_fx = True
        for sx, sy, sr, ph in [(208, 138, 13.0, 0.0), (176, 186, 10.0, 0.5)]:
            p = 0.5 + 0.5 * math.sin(tau * (2.0 * t + ph))
            _draw_four_point_star(draw, sx, sy, sr * (0.7 + 0.4 * p), (255, 222, 116, int(100 + 150 * p)))

    if not has_fx:
        return None
    return ov.resize((VIDEO_SIZE, VIDEO_SIZE), Image.Resampling.LANCZOS)


def blink_envelope(t: float, centers: tuple[float, ...], half_width: float = 0.036) -> float:
    """自然快速的眨眼曲线：0=睁眼，1=全闭眼。"""
    val = 0.0
    for c in centers:
        d = abs(t - c)
        if d < half_width:
            u = 1.0 - d / half_width
            val = max(val, min(1.0, u * 2.2))
    return val * val * (3.0 - 2.0 * val)


def render_frame(sprites: dict[str, np.ndarray], clip: str, t: float) -> Image.Image:
    """根据动作名与归一化相位 t ∈ [0, 1) 渲染单帧 384×384 透明动画帧。"""
    tau = 2.0 * math.pi
    s1 = math.sin(tau * t)
    c1 = math.cos(tau * t)
    s2 = math.sin(tau * 2.0 * t)
    s3 = math.sin(tau * 3.0 * t)

    pm_base = sprites["idle"]
    pm_blink: np.ndarray | None = None
    blink_w = 0.0
    kw: dict = {
        "breath": s1 * 0.7,
        "tail_wag": 0.65,
        "tail_phase": tau * t,
        "hair_sway": s1 * 0.5,
    }

    if clip == "idle":
        pm_base = sprites["idle"]
        pm_blink = sprites["idle-blink"]
        blink_w = blink_envelope(t, (0.42, 0.80), half_width=0.032)
        kw = {
            "breath": s1 * 0.85,
            "body_deg": s1 * 1.1,
            "head_deg": math.sin(tau * t - 0.35) * 2.1,
            "tail_wag": 0.85,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": max(0.0, math.sin(tau * 2.0 * t - 0.8)) ** 4 * 0.55,
            "hair_sway": math.sin(tau * t - 0.5) * 0.7,
        }

    elif clip == "thinking":
        pm_base = sprites["thinking"]
        kw = {
            "breath": s1 * 0.6,
            "body_deg": s1 * 1.2,
            "head_deg": 2.4 + s1 * 3.2,
            "tail_wag": 0.55,
            "tail_phase": tau * t,
            "ear_perk": 0.45 * abs(s1),
            "hair_sway": s1 * 0.6,
        }

    elif clip == "working":
        pm_base = sprites["working"]
        # 专注打字节奏：轻微快速起伏 + 尾巴愉悦轻摆
        type_bob = abs(math.sin(tau * 3.0 * t))
        kw = {
            "ty": -type_bob * 4.2,
            "breath": s2 * 0.5,
            "head_deg": math.sin(tau * 2.0 * t) * 1.8,
            "body_deg": math.sin(tau * 1.0 * t) * 0.9,
            "tail_wag": 0.8,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": 0.3 * type_bob,
            "hair_sway": math.sin(tau * 2.0 * t - 0.3) * 0.5,
        }

    elif clip == "waiting":
        pm_base = sprites["waiting"]
        hop = abs(s2)
        kw = {
            "ty": -hop * 14.0,
            "sx": 1.0 - 0.02 * hop,
            "sy": 1.0 + 0.025 * hop,
            "body_deg": s2 * 3.4,
            "head_deg": math.sin(tau * 2.0 * t - 0.25) * 3.5,
            "tail_wag": 1.25,
            "tail_phase": tau * 3.0 * t,
            "ear_perk": hop * 0.75,
            "hair_sway": s2 * 1.1,
        }

    elif clip == "celebrating":
        pm_base = sprites["celebrating"]
        hop = abs(s2)
        squash = math.cos(tau * 4.0 * t) * 0.032
        kw = {
            "ty": -hop * 28.0,
            "sx": 1.0 - squash,
            "sy": 1.0 + squash,
            "body_deg": s1 * 4.2,
            "head_deg": s1 * 3.0,
            "tail_wag": 1.3,
            "tail_phase": tau * 3.0 * t,
            "ear_perk": hop * 0.85,
            "hair_sway": s1 * 1.3,
        }

    elif clip == "error":
        pm_base = sprites["error"]
        # 惊慌微颤：前段急颤后段稍稳
        env = 0.45 + 0.55 * (0.5 - 0.5 * c1)
        shiver = math.sin(tau * 6.0 * t) * env
        kw = {
            "tx": shiver * 7.0,
            "ty": abs(s2) * 3.5,
            "body_deg": shiver * 2.2,
            "head_deg": -shiver * 2.8,
            "breath": s2 * 0.8,
            "tail_wag": 0.4,
            "tail_phase": tau * 4.0 * t,
            "ear_perk": -0.65 * env,
            "hair_sway": shiver * 0.9,
        }

    elif clip == "sleeping":
        pm_base = sprites["sleeping"]
        kw = {
            "breath": s1 * 1.15,
            "sx": 1.0 + 0.016 * s1,
            "sy": 1.0 - 0.014 * s1,
            "head_deg": s1 * 1.1,
            "tail_wag": 0.2,
            "tail_phase": tau * t,
            "hair_sway": s1 * 0.25,
        }

    elif clip == "wave":
        pm_base = sprites["waiting"]
        kw = {
            "ty": -abs(s2) * 10.0,
            "body_deg": s2 * 4.0,
            "head_deg": math.sin(tau * 2.0 * t - 0.2) * 3.8,
            "tail_wag": 1.2,
            "tail_phase": tau * 3.0 * t,
            "ear_perk": abs(s2) * 0.7,
            "hair_sway": s2 * 1.2,
        }

    elif clip == "click-response":
        pm_base = sprites["waiting"]
        pop = math.sin(math.pi * t) ** 0.75
        kw = {
            "ty": -pop * 22.0,
            "sx": 1.0 - 0.03 * math.sin(tau * t),
            "sy": 1.0 + 0.04 * math.sin(math.pi * t),
            "body_deg": s1 * 3.8,
            "head_deg": s1 * 4.2,
            "tail_wag": 1.3,
            "tail_phase": tau * 3.0 * t,
            "ear_perk": pop * 0.9,
            "hair_sway": s1 * 1.3,
        }

    elif clip == "nose-boop":
        pm_base = sprites["heart"]
        # 轻碰微后仰再娇羞回弹
        recoil = math.sin(math.pi * t) ** 1.3
        kw = {
            "ty": -recoil * 8.0,
            "sx": 1.0 + 0.025 * recoil,
            "sy": 1.0 - 0.02 * recoil,
            "head_deg": -recoil * 6.5,
            "body_deg": -recoil * 2.5,
            "tail_wag": 1.1,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": recoil * 0.85,
            "hair_sway": -recoil * 1.0,
        }

    elif clip == "stretch":
        pm_base = sprites["idle-blink"]
        st = math.sin(math.pi * t) ** 1.1
        kw = {
            "ty": -st * 12.0,
            "sx": 1.0 - 0.042 * st,
            "sy": 1.0 + 0.068 * st,
            "head_deg": -st * 4.5,
            "breath": st * 1.3,
            "tail_wag": 1.0,
            "tail_phase": tau * t,
            "ear_perk": st * 0.9,
            "hair_sway": st * 0.7,
        }

    elif clip == "knead":
        pm_base = sprites["idle-blink"]
        # 软萌左右踩奶轻晃
        kw = {
            "ty": -abs(s2) * 7.5,
            "sx": 1.0 + 0.02 * s2,
            "sy": 1.0 - 0.02 * s2,
            "body_deg": s2 * 3.6,
            "head_deg": -s2 * 2.5,
            "tail_wag": 1.15,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": 0.4 * abs(s2),
            "hair_sway": s2 * 1.0,
        }

    elif clip == "rub-face":
        pm_base = sprites["idle-blink"]
        kw = {
            "tx": s2 * 8.0,
            "body_deg": s2 * 2.8,
            "head_deg": s2 * 7.5,
            "breath": s1 * 0.8,
            "tail_wag": 1.1,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": 0.5 * abs(s2),
            "hair_sway": s2 * 1.3,
        }

    elif clip == "scratch-ear":
        pm_base = sprites["idle"]
        pm_blink = sprites["idle-blink"]
        blink_w = blink_envelope(t, (0.5,), half_width=0.22)
        flutter = math.sin(tau * 4.0 * t) * math.sin(math.pi * t)
        kw = {
            "body_deg": -3.2 * math.sin(math.pi * t),
            "head_deg": -8.5 * math.sin(math.pi * t) + flutter * 2.2,
            "ear_perk": 1.2 * flutter,
            "tail_wag": 0.9,
            "tail_phase": tau * 2.0 * t,
            "hair_sway": flutter * 0.9,
        }

    elif clip == "head-tilt":
        pm_base = sprites["thinking"]
        hold = math.sin(math.pi * t) ** 0.7
        kw = {
            "body_deg": hold * 2.5,
            "head_deg": hold * 11.5,
            "ear_perk": hold * 0.8,
            "tail_wag": 0.7,
            "tail_phase": tau * t,
            "hair_sway": hold * 1.1,
        }

    elif clip == "look-around":
        pm_base = sprites["thinking"]
        scan = math.sin(tau * t)
        kw = {
            "tx": scan * 12.0,
            "body_deg": scan * 3.5,
            "head_deg": scan * 8.5,
            "ear_perk": abs(scan) * 0.7,
            "tail_wag": 0.9,
            "tail_phase": tau * 2.0 * t,
            "hair_sway": scan * 1.2,
        }

    elif clip == "clap":
        pm_base = sprites["celebrating"]
        beat = abs(s3)
        kw = {
            "ty": -beat * 14.0,
            "sx": 1.0 - 0.025 * beat,
            "sy": 1.0 + 0.03 * beat,
            "body_deg": s1 * 3.2,
            "head_deg": s2 * 2.6,
            "tail_wag": 1.25,
            "tail_phase": tau * 3.0 * t,
            "ear_perk": beat * 0.8,
            "hair_sway": s2 * 1.1,
        }

    elif clip == "jump":
        pm_base = sprites["celebrating"]
        # 经典动画三段：0..0.18 蓄力下蹲 -> 0.18..0.82 抛物线高跳 -> 0.82..1.0 落地回弹
        if t < 0.18:
            u = math.sin(math.pi * t / 0.18)
            ty = u * 12.0
            sx, sy = 1.0 + 0.065 * u, 1.0 - 0.065 * u
        elif t < 0.82:
            u = (t - 0.18) / 0.64
            arc = math.sin(math.pi * u)
            ty = -arc * 28.0
            sx, sy = 1.0 - 0.032 * arc, 1.0 + 0.036 * arc
        else:
            u = math.sin(math.pi * (t - 0.82) / 0.18)
            ty = u * 9.0
            sx, sy = 1.0 + 0.048 * u, 1.0 - 0.048 * u
        kw = {
            "ty": ty,
            "sx": sx,
            "sy": sy,
            "body_deg": s1 * 3.0,
            "tail_wag": 1.3,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": max(0.0, -ty / 28.0) * 0.55,
            "hair_sway": s1 * 1.2,
        }

    elif clip == "dance":
        pm_base = sprites["waiting"]
        groove = abs(s2)
        kw = {
            "tx": s1 * 16.0,
            "ty": -groove * 15.0,
            "sx": 1.0 - 0.022 * groove,
            "sy": 1.0 + 0.028 * groove,
            "body_deg": s1 * 6.5,
            "head_deg": math.sin(tau * t - 0.45) * 6.0,
            "tail_wag": 1.4,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": groove * 0.75,
            "hair_sway": math.sin(tau * t - 0.6) * 1.8,
        }

    elif clip == "spin":
        # 优雅 360° 轻跃旋转：利用 cos(2πt) 实现丝滑透视翻转
        pm_base = sprites["celebrating"]
        spin_cos = math.cos(tau * t)
        flip = spin_cos < 0.0
        sx = max(0.14, abs(spin_cos))
        lift = math.sin(math.pi * t)
        kw = {
            "ty": -lift * 26.0,
            "sx": sx,
            "sy": 1.0 + 0.035 * lift,
            "flip_x": flip,
            "head_deg": s1 * 3.0,
            "tail_wag": 1.1,
            "tail_phase": tau * 2.0 * t,
            "hair_sway": s1 * 1.5,
        }

    elif clip == "yawn":
        pm_base = sprites["idle-blink"]
        y_env = math.sin(math.pi * t) ** 1.15
        kw = {
            "ty": -y_env * 6.0,
            "sx": 1.0 - 0.028 * y_env,
            "sy": 1.0 + 0.045 * y_env,
            "head_deg": -y_env * 6.5,
            "breath": y_env * 1.3,
            "tail_wag": 0.45,
            "tail_phase": tau * t,
            "ear_perk": -y_env * 0.45,
            "hair_sway": y_env * 0.5,
        }

    elif clip == "bow":
        pm_base = sprites["idle"]
        pm_blink = sprites["idle-blink"]
        dip = math.sin(math.pi * t) ** 1.25
        blink_w = min(1.0, dip * 1.4)
        kw = {
            "ty": dip * 18.0,
            "sx": 1.0 + 0.03 * dip,
            "sy": 1.0 - 0.08 * dip,
            "body_deg": dip * 3.0,
            "head_deg": dip * 5.5,
            "tail_wag": 0.6,
            "tail_phase": tau * t,
            "ear_perk": dip * 0.35,
            "hair_sway": dip * 0.7,
        }

    elif clip == "finger-heart":
        pm_base = sprites["heart"]
        pulse = math.sin(tau * 2.0 * t)
        kw = {
            "ty": -abs(pulse) * 9.0,
            "sx": 1.0 + 0.02 * pulse,
            "sy": 1.0 - 0.015 * pulse,
            "body_deg": s1 * 3.2,
            "head_deg": math.sin(tau * t - 0.2) * 4.5,
            "tail_wag": 1.2,
            "tail_phase": tau * 2.0 * t,
            "ear_perk": abs(pulse) * 0.65,
            "hair_sway": s1 * 1.1,
        }

    warped = warp_sprite(pm_base, **kw)
    if pm_blink is not None and blink_w > 0.01:
        warped_blink = warp_sprite(pm_blink, **kw)
        warped = warped * (1.0 - blink_w) + warped_blink * blink_w

    frame = pm_to_pil(warped)
    fx = render_fx_layer(clip, t)
    if fx is not None:
        frame.alpha_composite(fx)
    return frame


def encode_webm(video_path: Path, frames: list[Image.Image]) -> None:
    """将 RGBA 帧序列直接通过管道编码为无音轨 VP9-alpha WebM，并验证透明通道完整性。"""
    subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            f"{VIDEO_SIZE}x{VIDEO_SIZE}",
            "-r",
            str(FPS),
            "-i",
            "pipe:0",
            "-an",
            "-map_metadata",
            "-1",
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuva420p",
            "-crf",
            "23",
            "-b:v",
            "0",
            "-deadline",
            "good",
            "-cpu-used",
            "4",
            "-row-mt",
            "1",
            "-auto-alt-ref",
            "0",
            "-threads",
            "4",
            "-fflags",
            "+bitexact",
            "-flags:v",
            "+bitexact",
            str(video_path),
        ],
        input=b"".join(f.tobytes() for f in frames),
        check=True,
    )
    # 严格验证 VP9 实际包含透明与不透明像素
    alpha = subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-c:v",
            "libvpx-vp9",
            "-i",
            str(video_path),
            "-vf",
            "alphaextract",
            "-frames:v",
            "1",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        capture_output=True,
        check=True,
    ).stdout
    if len(alpha) != VIDEO_SIZE * VIDEO_SIZE or 0 not in alpha or 255 not in alpha:
        raise RuntimeError(f"VP9 alpha verification failed for {video_path}")


def encode_webp_strip(strip_path: Path, frames: list[Image.Image]) -> None:
    """按步长 STRIDE 采样输出 192×192 横排 WebP 精灵图。"""
    sampled = [frames[i] for i in range(0, len(frames), STRIDE)]
    strip = Image.new("RGBA", (SPRITE_SIZE * len(sampled), SPRITE_SIZE), (0, 0, 0, 0))
    for i, frame in enumerate(sampled):
        thumb = frame.resize((SPRITE_SIZE, SPRITE_SIZE), Image.Resampling.LANCZOS)
        strip.paste(thumb, (i * SPRITE_SIZE, 0))
    strip.save(strip_path, format="WEBP", quality=88, method=5)


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build_contact_sheet(samples: dict[str, list[Image.Image]]) -> Path:
    """生成关键帧动态对比检验图（展示 8 个核心动作在深色 IDE 背景下的实际渲染帧）。"""
    cell = 192
    keys = list(samples.keys())
    cols = 4
    rows = len(keys)
    sheet = Image.new("RGBA", (cols * cell, rows * cell), (22, 26, 38, 255))
    for r, key in enumerate(keys):
        for c, frame in enumerate(samples[key][:cols]):
            sheet.alpha_composite(
                frame.resize((cell, cell), Image.Resampling.LANCZOS), (c * cell, r * cell)
            )
    QA_DIR.mkdir(parents=True, exist_ok=True)
    out = QA_DIR / "motion-contact-sheet.png"
    sheet.convert("RGB").save(out, quality=94)
    return out


def main() -> None:
    sprites = {
        name: load_premultiplied(name)
        for name in (
            "idle",
            "idle-blink",
            "working",
            "waiting",
            "sleeping",
            "thinking",
            "celebrating",
            "error",
            "heart",
        )
    }

    all_clips = {**STATES, **ACTIONS}
    stage_dir = Path(tempfile.mkdtemp(prefix=".starlight-stage-", dir=OUTPUT_DIR))
    pack_dir = stage_dir / PACK_ID
    assets_dir = pack_dir / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    qa_keys = ["idle", "working", "waiting", "celebrating", "thinking", "error", "sleeping", "finger-heart"]
    qa_samples: dict[str, list[Image.Image]] = {}

    clips_desc = {}
    manifest_files = []

    try:
        for clip, sprite_frames in all_clips.items():
            total_frames = sprite_frames * STRIDE
            frames = [render_frame(sprites, clip, i / total_frames) for i in range(total_frames)]

            # 校验每一帧内容不顶边（避免边缘硬裁切）
            for idx, fr in enumerate(frames):
                box = fr.getchannel("A").point(lambda v: 255 if v >= 16 else 0).getbbox()
                if not box or box[0] <= 0 or box[1] <= 0 or box[2] >= VIDEO_SIZE or box[3] >= VIDEO_SIZE:
                    raise RuntimeError(f"{clip} frame {idx} touches canvas edge: bbox={box}")

            if clip in qa_keys:
                # 均匀抽取 4 个关键相位用于肉眼审阅
                qa_samples[clip] = [
                    frames[0],
                    frames[total_frames // 4],
                    frames[total_frames // 2],
                    frames[(3 * total_frames) // 4],
                ]
                if clip == "idle":
                    # 第 3 帧特意截取闭眼眨眼瞬间以验证眨眼效果
                    qa_samples[clip][2] = frames[round(total_frames * 0.42)]

            webm_path = assets_dir / f"{clip}.webm"
            webp_path = assets_dir / f"{clip}.webp"
            encode_webm(webm_path, frames)
            encode_webp_strip(webp_path, frames)

            clips_desc[clip] = {
                "sources": [
                    {"renderer": "video-alpha", "path": f"assets/{clip}.webm", "mimeType": "video/webm"},
                    {
                        "renderer": "spritesheet",
                        "path": f"assets/{clip}.webp",
                        "mimeType": "image/webp",
                        "frameWidth": SPRITE_SIZE,
                        "frameHeight": SPRITE_SIZE,
                        "frameCount": sprite_frames,
                        "framesPerSecond": FPS // STRIDE,
                    },
                ]
            }

            for rel, p in [(f"assets/{clip}.webm", webm_path), (f"assets/{clip}.webp", webp_path)]:
                data = p.read_bytes()
                manifest_files.append(
                    {"path": rel, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
                )
            print(
                f"rendered {clip:15s}: {total_frames:3d}f  webm={webm_path.stat().st_size // 1024:3d}KB  webp={webp_path.stat().st_size // 1024:3d}KB",
                flush=True,
            )

        pack_descriptor = {
            "schemaVersion": 1,
            "id": PACK_ID,
            "name": PACK_NAME,
            "version": PACK_VERSION,
            "permissions": [],
            "clips": clips_desc,
            "states": {
                st: {"clips": ["waiting" if st == "waiting_input" else st], "weights": [1]}
                for st in PET_STATES
            },
            "actions": [
                {"id": act, "clips": [act], "priority": 1, "interruptible": True}
                for act in ACTIONS
            ],
        }
        manifest = {"schemaVersion": 1, "algorithm": "sha256", "files": manifest_files}

        (pack_dir / "pet-pack.json").write_text(
            json.dumps(pack_descriptor, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n"
        )
        (pack_dir / "assets.manifest.json").write_text(
            json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n"
        )

        # 只输出候选包。正式目录可能已含人工修改或其他版本，禁止覆盖。
        target = Path(tempfile.mkdtemp(prefix="candidate-", dir=OUTPUT_DIR))
        target_pack = target / "packs" / PACK_ID
        target_avatar = target / "variants" / "starlight.png"
        target_pack.parent.mkdir()
        target_avatar.parent.mkdir()
        shutil.move(str(pack_dir), str(target_pack))
        shutil.copy2(SPRITES_DIR / "avatar-320.png", target_avatar)
        print(f"Candidate: {target}")

        total_bytes = sum(f["bytes"] for f in manifest_files)
        print(f"\nRendered {PACK_ID}: {len(manifest_files)} files, {total_bytes / (1024 * 1024):.2f} MiB")
        print(f"packDescriptorSha256: {sha256_file(target_pack / 'pet-pack.json')}")
        print(f"assetsManifestSha256: {sha256_file(target_pack / 'assets.manifest.json')}")
        print(f"avatarSha256:         {sha256_file(target_avatar)}")

        qa_out = build_contact_sheet(qa_samples)
        print(f"Motion QA sheet:      {qa_out}")
    finally:
        if stage_dir.exists():
            shutil.rmtree(stage_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
