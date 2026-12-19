"""从星夜小招绿幕原画提取高精透明 RGBA 立绘、归一化构图、合成自然眨眼帧并生成 320×320 头像。

离线素材管线，不进入桌宠运行时依赖。
先将八张姿态原画按 SOURCES 中的名称放在 renders/starlight-neko/raw 下（例如 idle.jpg）。
用法：
  uv run --with pillow --with numpy --with scipy python apps/desktop/recipes/starlight-neko/extract_sprites.py
"""

from __future__ import annotations

from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw
from scipy import ndimage

REPO_ROOT = Path(__file__).resolve().parents[4]
RAW_DIR = REPO_ROOT / "renders" / "starlight-neko" / "raw"
SPRITES_DIR = REPO_ROOT / "renders" / "starlight-neko" / "sprites"
PREVIEW_DIR = REPO_ROOT / "renders" / "starlight-neko" / "qa"
SOURCES = ("idle", "working", "waiting", "sleeping", "thinking", "celebrating", "error", "heart")

MASTER_SIZE = 768
GROUND_Y = 706

# 站立姿态统一高度；坐姿（working）与蜷睡（sleeping）精确按头宽 1:1 锁定，切态时头身不跳变。
TARGET_LAYOUT = {
    "idle": {"height": 626, "ground_y": GROUND_Y, "x_bias": 0},
    "waiting": {"height": 632, "ground_y": GROUND_Y, "x_bias": -10},
    "thinking": {"height": 626, "ground_y": GROUND_Y, "x_bias": 4},
    "celebrating": {"height": 626, "ground_y": GROUND_Y - 10, "x_bias": 4},
    "error": {"height": 620, "ground_y": GROUND_Y, "x_bias": 4},
    "heart": {"height": 626, "ground_y": GROUND_Y, "x_bias": 4},
    "working": {"height": 476, "ground_y": GROUND_Y + 2, "x_bias": -8},
    "sleeping": {"height": 442, "ground_y": GROUND_Y + 4, "x_bias": 4},
}


def extract_chroma_rgba(img: Image.Image) -> Image.Image:
    """针对纯 #00E640 绿幕的高精边缘抗锯齿抠像 + 最近不透明像素色溢净化。"""
    arr = np.asarray(img.convert("RGB"), dtype=np.float32)
    r, g, b = arr[:, :, 0], arr[:, :, 1], arr[:, :, 2]

    max_rb = np.maximum(r, b)
    g_dom = g - max_rb

    lo, hi = 18.0, 92.0
    alpha = np.clip((hi - g_dom) / (hi - lo), 0.0, 1.0)

    fg_bin = alpha > 0.12
    labeled, count = ndimage.label(fg_bin)
    if count > 0:
        sizes = ndimage.sum(fg_bin, labeled, range(1, count + 1))
        keep = np.zeros(count + 1, dtype=bool)
        for idx, sz in enumerate(sizes, start=1):
            if sz >= 400:
                keep[idx] = True
        alpha = np.where(keep[labeled], alpha, 0.0)

    solid = alpha >= 0.96
    dist_from_bg = ndimage.distance_transform_edt(alpha > 0.04)

    clean = arr.copy()
    near_edge = (dist_from_bg > 0) & (dist_from_bg <= 3.5)
    g_cap = np.minimum(clean[:, :, 1], 0.5 * (clean[:, :, 0] + clean[:, :, 2]) + 3.0)
    clean[:, :, 1] = np.where(near_edge & (clean[:, :, 1] > max_rb), g_cap, clean[:, :, 1])

    safe_interior = solid & (dist_from_bg >= 2.2)
    if np.any(safe_interior):
        _, indices = ndimage.distance_transform_edt(~safe_interior, return_indices=True)
        bleed_rgb = clean[indices[0], indices[1]]
        replace_mask = (alpha > 0.0) & (~safe_interior)
        blend = np.clip((dist_from_bg - 0.8) / 1.4, 0.0, 1.0)
        blend = np.where(solid, blend, 0.0)[..., None]
        clean = np.where(
            replace_mask[..., None],
            clean * blend + bleed_rgb * (1.0 - blend),
            clean,
        )

    clean = np.where((alpha > 0.004)[..., None], clean, 0.0)
    rgba = np.dstack([
        np.clip(np.round(clean), 0, 255).astype(np.uint8),
        np.clip(np.round(alpha * 255.0), 0, 255).astype(np.uint8),
    ])
    return Image.fromarray(rgba, mode="RGBA")


def normalize_sprite(rgba: Image.Image, target_h: int, ground_y: int, x_bias: int) -> Image.Image:
    """按可见轮廓紧致裁切后以 Lanczos 缩放到统一 768×768 母版并贴齐脚底基准线。"""
    alpha = rgba.getchannel("A")
    mask = alpha.point(lambda v: 255 if v >= 16 else 0)
    bbox = mask.getbbox()
    if not bbox:
        raise ValueError("Extracted sprite is completely empty")
    cropped = rgba.crop(bbox)
    cw, ch = cropped.size
    scale = target_h / ch
    new_w = max(1, round(cw * scale))
    new_h = max(1, round(ch * scale))
    max_w = MASTER_SIZE - 88
    if new_w > max_w:
        scale = max_w / cw
        new_w = max(1, round(cw * scale))
        new_h = max(1, round(ch * scale))

    resized = cropped.resize((new_w, new_h), Image.Resampling.LANCZOS)

    a_arr = np.asarray(resized.getchannel("A"), dtype=np.float32)
    upper = a_arr[: int(new_h * 0.55), :]
    xs = np.arange(new_w, dtype=np.float32)
    head_cx = float((upper.sum(axis=0) * xs).sum() / max(upper.sum(), 1.0))

    canvas = Image.new("RGBA", (MASTER_SIZE, MASTER_SIZE), (0, 0, 0, 0))
    paste_x = round(MASTER_SIZE / 2 - head_cx + x_bias)
    paste_y = round(ground_y - new_h)
    paste_x = max(24, min(MASTER_SIZE - new_w - 24, paste_x))
    paste_y = max(24, min(MASTER_SIZE - new_h - 24, paste_y))
    canvas.alpha_composite(resized, (paste_x, paste_y))
    return canvas


def synthesize_blink(idle: Image.Image, _heart: Image.Image) -> Image.Image:
    """基于原图精确皮肤梯度清除睁眼并绘制 4× 抗锯齿手绘风微笑闭眼睫毛，保持刘海发丝完整。"""
    idle_arr = np.asarray(idle, dtype=np.float32).copy()
    h, w = idle_arr.shape[:2]

    # 检测冷色调银白/星蓝刘海（B >= R - 4 且亮度较高，或蓝紫阴影区 B > R + 2）以保护垂在眼前的发丝。
    r0, g0, b0 = idle_arr[:, :, 0], idle_arr[:, :, 1], idle_arr[:, :, 2]
    is_hair_base = ((b0 >= r0 - 4.0) & (b0 > 158.0)) | ((b0 > r0 + 4.0) & (b0 > 110.0))

    # 精确覆盖左右眼（包含上下睫毛与外眼角，idle 头部有约 -6° 轻微歪头）。
    # 通过实测 idle.png (768x768) 眼眶坐标：
    # 左眼中心约 (331, 270)，右眼中心约 (424, 256)，略带 -8° 倾角。
    eyes = [
        {"cx": 331.0, "cy": 267.0, "rx": 36.5, "ry": 29.5, "angle_deg": -8.0, "side": -1},
        {"cx": 424.0, "cy": 255.0, "rx": 37.0, "ry": 30.0, "angle_deg": -8.0, "side": 1},
    ]

    for eye in eyes:
        cx, cy = eye["cx"], eye["cy"]
        rx, ry = eye["rx"], eye["ry"]
        rad = np.deg2rad(eye["angle_deg"])
        ca, sa = np.cos(rad), np.sin(rad)

        x0, x1 = int(cx - rx - 18), int(cx + rx + 18)
        y0, y1 = int(cy - ry - 26), int(cy + ry + 16)
        yy, xx = np.mgrid[y0:y1, x0:x1]
        dx = xx - cx
        dy = yy - cy
        ux = (dx * ca + dy * sa) / rx
        uy = (-dx * sa + dy * ca) / ry
        dist = np.sqrt(ux * ux + uy * uy)

        roi = idle_arr[y0:y1, x0:x1, :3]
        roi_luma = 0.299 * roi[:, :, 0] + 0.587 * roi[:, :, 1] + 0.114 * roi[:, :, 2]

        # 仅保留与顶部额头发区连通的冷色调刘海，彻底排除瞳孔内白色高光孤岛！
        cool_hair = ((roi[:, :, 2] >= roi[:, :, 0] - 5.0) & (roi[:, :, 2] > 148.0)) | (
            (roi[:, :, 2] > roi[:, :, 0] + 5.0) & (roi[:, :, 2] > 105.0)
        )
        # 加上刘海尖端外侧紧贴的细线条（限定在眼上方 uy < -0.35）
        labeled, num = ndimage.label(cool_hair)
        top_labels = set(np.unique(labeled[:6, :])) - {0}
        # 侧边鬓发（靠近外侧耳垂方向）也保护
        edge_labels = set(np.unique(labeled[:, :4])) | set(np.unique(labeled[:, -4:]))
        keep_labels = top_labels | (edge_labels - {0})
        hair_in_eye = np.isin(labeled, list(keep_labels))
        hair_dil = ndimage.binary_dilation(hair_in_eye, iterations=2)
        hair_mask = hair_in_eye | (hair_dil & (uy < -0.35) & (roi_luma < 195.0))
        hair_soft = ndimage.gaussian_filter(hair_mask.astype(np.float32), sigma=0.75)

        # 采样眼眶外环的明亮暖桃肤色（避开腮红与阴影，只取中性洁净皮肤）
        ring = (
            (dist >= 1.02)
            & (dist <= 1.38)
            & (~hair_mask)
            & ((roi[:, :, 0] - roi[:, :, 2]) > 8.0)
            & ((roi[:, :, 0] - roi[:, :, 1]) < 36.0)
            & (roi_luma > 208.0)
        )
        if np.sum(ring) >= 16:
            skin_med = np.median(roi[ring], axis=0)
            # 轻微竖向亮度渐变（眉骨略亮、眼下微暖）
            skin_plane = np.empty_like(roi)
            for ch in range(3):
                skin_plane[:, :, ch] = skin_med[ch] - uy * 3.5
            skin_plane = np.clip(skin_plane, 0.0, 255.0)
        else:
            skin_plane = np.full_like(roi, [254.0, 236.0, 224.0])

        # 平滑填充眼眶区域，彻底抹去睁眼瞳孔、眼白与睫毛
        erase_w = np.clip((1.05 - dist) / 0.22, 0.0, 1.0)
        erase_w = erase_w * erase_w * (3.0 - 2.0 * erase_w)
        erase_w *= 1.0 - np.clip(hair_soft * 1.4, 0.0, 1.0)
        roi_clean = roi * (1.0 - erase_w[..., None]) + skin_plane * erase_w[..., None]

        # 在 4× 超采样画布上绘制精致二次元上扬弯月微笑闭眼睫毛（与原画深暖棕睫毛同色 #563228）
        ss = 4
        pw, ph = x1 - x0, y1 - y0
        ov = Image.new("RGBA", (pw * ss, ph * ss), (0, 0, 0, 0))
        draw = ImageDraw.Draw(ov)

        def to_ov(lx: float, ly: float) -> tuple[float, float]:
            px = (lx * rx * ca - ly * ry * sa) + (cx - x0)
            py = (lx * rx * sa + ly * ry * ca) + (cy - y0)
            return (px * ss, py * ss)

        side = eye["side"]
        ts = np.linspace(-0.78, 0.78, 48)
        upper_pts = []
        lower_pts = []
        for t in ts:
            arch = -0.28 * (1.0 - (t / 0.78) ** 2) + 0.14
            wing = -0.09 * max(0.0, (t * side - 0.48) / 0.30) ** 1.5
            thick = 0.175 * (np.sin(np.pi * (t + 0.78) / 1.56) ** 0.72)
            thick *= 1.0 + 0.20 * (t * side)
            upper_pts.append(to_ov(t, arch + wing - thick * 0.56))
            lower_pts.append(to_ov(t, arch + wing + thick * 0.44))

        shadow_pts = [to_ov(t, -0.28 * (1.0 - (t / 0.78) ** 2) + 0.25) for t in ts]
        draw.line(shadow_pts, fill=(230, 182, 170, 80), width=round(3.5 * ss))

        poly = upper_pts + list(reversed(lower_pts))
        draw.polygon(poly, fill=(85, 49, 40, 255))

        wing_pts = [
            to_ov(0.64 * side, 0.07),
            to_ov(0.84 * side, 0.01),
            to_ov(0.93 * side, -0.09),
        ]
        draw.line(wing_pts, fill=(85, 49, 40, 235), width=round(2.5 * ss))

        crease_pts = [
            to_ov(t, -0.26 * (1.0 - (t / 0.62) ** 2) - 0.22)
            for t in np.linspace(-0.52, 0.52, 24)
        ]
        draw.line(crease_pts, fill=(140, 96, 86, 105), width=round(1.4 * ss))

        ov_small = np.asarray(ov.resize((pw, ph), Image.Resampling.LANCZOS), dtype=np.float32)
        lash_a = (ov_small[:, :, 3] / 255.0) * (1.0 - np.clip(hair_soft * 1.4, 0.0, 1.0))
        final_roi = roi_clean * (1.0 - lash_a[..., None]) + ov_small[:, :, :3] * lash_a[..., None]
        idle_arr[y0:y1, x0:x1, :3] = final_roi

    return Image.fromarray(np.clip(np.round(idle_arr), 0, 255).astype(np.uint8), mode="RGBA")


def build_avatar(idle_master: Image.Image) -> Image.Image:
    """生成 320×320 清晰透明上半身头像（脸部与红结金铃严格居中，突出二次元质感）。"""
    alpha = idle_master.getchannel("A")
    bbox = alpha.point(lambda v: 255 if v >= 16 else 0).getbbox()
    assert bbox is not None
    top_y = max(0, bbox[1] - 14)
    crop_size = 416
    # 取猫耳与脸部区间中心（排除右下方伸出的尾巴），保证头像视觉严格居中。
    a_arr = np.asarray(alpha, dtype=np.float32)
    head_band = a_arr[bbox[1] : bbox[1] + 280, :]
    xs = np.arange(MASTER_SIZE, dtype=np.float32)
    cx = float((head_band.sum(axis=0) * xs).sum() / max(head_band.sum(), 1.0))
    left_x = round(cx - crop_size / 2)
    left_x = max(0, min(MASTER_SIZE - crop_size, left_x))
    top_y = max(0, min(MASTER_SIZE - crop_size, top_y))
    crop = idle_master.crop((left_x, top_y, left_x + crop_size, top_y + crop_size))

    arr = np.asarray(crop, dtype=np.float32).copy()
    fade_h = 38
    ys = np.arange(crop_size, dtype=np.float32)
    fade = np.clip((crop_size - 1 - ys) / fade_h, 0.0, 1.0)
    fade = fade * fade * (3.0 - 2.0 * fade)
    arr[:, :, 3] *= fade[:, None]
    faded = Image.fromarray(np.clip(np.round(arr), 0, 255).astype(np.uint8), mode="RGBA")
    return faded.resize((320, 320), Image.Resampling.LANCZOS)


def make_qa_sheets(
    sprites: dict[str, Image.Image], blink: Image.Image, avatar: Image.Image
) -> tuple[Path, Path]:
    cell = 256
    names = list(sprites.keys())
    cols, rows = 4, 2
    sheet = Image.new("RGBA", (cols * cell, rows * cell * 2 + 280), (24, 27, 38, 255))

    def draw_checker(w: int, h: int, step: int = 16) -> Image.Image:
        tile = Image.new("RGBA", (w, h), (225, 228, 236, 255))
        draw = ImageDraw.Draw(tile)
        for y in range(0, h, step):
            for x in range(0, w, step):
                if ((x // step) + (y // step)) % 2 == 0:
                    draw.rectangle([x, y, x + step - 1, y + step - 1], fill=(204, 209, 220, 255))
        return tile

    for i, name in enumerate(names):
        r_idx, c_idx = divmod(i, cols)
        thumb = sprites[name].resize((cell, cell), Image.Resampling.LANCZOS)
        sheet.alpha_composite(thumb, (c_idx * cell, r_idx * cell))

    white_bg = Image.new("RGBA", (cols * cell, rows * cell), (255, 255, 255, 255))
    sheet.paste(white_bg, (0, rows * cell))
    for i, name in enumerate(names):
        r_idx, c_idx = divmod(i, cols)
        thumb = sprites[name].resize((cell, cell), Image.Resampling.LANCZOS)
        sheet.alpha_composite(thumb, (c_idx * cell, rows * cell + r_idx * cell))

    bottom_y = rows * cell * 2
    sheet.paste(draw_checker(cols * cell, 280), (0, bottom_y))
    sheet.alpha_composite(avatar.resize((240, 240), Image.Resampling.LANCZOS), (30, bottom_y + 20))

    PREVIEW_DIR.mkdir(parents=True, exist_ok=True)
    qa_path = PREVIEW_DIR / "alpha-qa-sheet.png"
    sheet.convert("RGB").save(qa_path, quality=95)

    # 专门的 1:1 睁眼 vs 合成眨眼面部放大对比图
    blink_cmp = Image.new("RGBA", (720, 360), (28, 32, 46, 255))
    face_open = sprites["idle"].crop((210, 80, 570, 440))
    face_shut = blink.crop((210, 80, 570, 440))
    blink_cmp.alpha_composite(face_open, (0, 0))
    blink_cmp.alpha_composite(face_shut, (360, 0))
    blink_path = PREVIEW_DIR / "blink-qa.png"
    blink_cmp.convert("RGB").save(blink_path, quality=95)
    return qa_path, blink_path


def main() -> None:
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    SPRITES_DIR.mkdir(parents=True, exist_ok=True)
    sprites: dict[str, Image.Image] = {}

    for name in SOURCES:
        dst_raw = RAW_DIR / f"{name}.jpg"
        with Image.open(dst_raw) as img:
            rgba = extract_chroma_rgba(img)
        layout = TARGET_LAYOUT[name]
        norm = normalize_sprite(rgba, layout["height"], layout["ground_y"], layout["x_bias"])
        norm.save(SPRITES_DIR / f"{name}.png")
        sprites[name] = norm

    blink = synthesize_blink(sprites["idle"], sprites["heart"])
    blink.save(SPRITES_DIR / "idle-blink.png")

    avatar = build_avatar(sprites["idle"])
    avatar.save(SPRITES_DIR / "avatar-320.png")

    qa_path, blink_path = make_qa_sheets(sprites, blink, avatar)
    print(f"QA sheet: {qa_path}")
    print(f"Blink QA: {blink_path}")


if __name__ == "__main__":
    main()
