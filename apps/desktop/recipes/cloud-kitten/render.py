"""用项目原创分层原画生成云团动作包与装扮头像。

离线制作使用 Pillow、resvg-py 和 FFmpeg，桌宠运行与构建直接读取导出的媒体。
用法：python render.py <新的输出目录>。输出包含 cloud-kitten/ 与 cloud-kitten.png。
"""

import argparse
import hashlib
import io
import json
import subprocess
from pathlib import Path

import resvg_py
from art import svg
from motion import ACTIONS, STATES, pose
from PIL import Image

FPS = 24
VIDEO_SIZE = 256
SPRITE_SIZE = 144


def write_json(file, value):
    file.write_text(
        json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )


def draw(clip, phase):
    data = resvg_py.svg_to_bytes(
        svg_string=svg(pose(clip, phase)), skip_system_fonts=True
    )
    with Image.open(io.BytesIO(data)) as image:
        return image.convert("RGBA")


def render_clip(assets, clip, duration, rest):
    count = round(FPS * duration)
    frames = [draw(clip, i / (count - 1)) for i in range(count)]
    # 看得见的像素与静止姿态完全一致，透明像素里的 RGB 不参与比较。
    for frame in (frames[0], frames[-1]):
        if frame.convert("RGBa").tobytes() != rest:
            raise ValueError(
                f"{clip}: first and last frames must match the resting pose"
            )
    for index, frame in enumerate(frames):
        alpha = frame.getchannel("A").point(lambda value: 255 if value >= 16 else 0)
        box = alpha.getbbox()
        if not box or min(box[:2]) <= 0 or max(box[2:]) >= VIDEO_SIZE:
            raise ValueError(
                f"{clip}: visible artwork touches the edge in frame {index}"
            )
    video = assets / f"{clip}.webm"
    subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            f"{VIDEO_SIZE}x{VIDEO_SIZE}",
            "-r",
            str(FPS),
            "-i",
            "-",
            "-an",
            "-map_metadata",
            "-1",
            "-c:v",
            "libvpx-vp9",
            "-threads",
            "2",
            "-cpu-used",
            "5",
            "-row-mt",
            "1",
            "-pix_fmt",
            "yuva420p",
            "-auto-alt-ref",
            "0",
            "-b:v",
            "0",
            "-crf",
            "23",
            "-fflags",
            "+bitexact",
            "-flags:v",
            "+bitexact",
            str(video),
        ],
        input=b"".join(frame.tobytes() for frame in frames),
        check=True,
    )
    sprite_count = count // 2
    strip = Image.new("RGBA", (SPRITE_SIZE * sprite_count, SPRITE_SIZE))
    for i in range(sprite_count):
        frame = frames[round(i * (count - 1) / (sprite_count - 1))]
        strip.paste(
            frame.resize((SPRITE_SIZE, SPRITE_SIZE), Image.Resampling.LANCZOS),
            (i * SPRITE_SIZE, 0),
        )
    sprite = assets / f"{clip}.webp"
    strip.save(sprite, lossless=True, method=4)
    return {
        "sources": [
            {
                "renderer": "video-alpha",
                "path": f"assets/{video.name}",
                "mimeType": "video/webm",
            },
            {
                "renderer": "spritesheet",
                "path": f"assets/{sprite.name}",
                "mimeType": "image/webp",
                "frameWidth": SPRITE_SIZE,
                "frameHeight": SPRITE_SIZE,
                "frameCount": sprite_count,
                "framesPerSecond": FPS // 2,
            },
        ]
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    output = parser.parse_args().output
    output.mkdir(parents=True, exist_ok=False)
    assets = output / "cloud-kitten" / "assets"
    assets.mkdir(parents=True)
    portrait = draw("breathe", 0)
    portrait.save(output / "cloud-kitten.png")
    rest = portrait.convert("RGBa").tobytes()
    clips = {}
    for clip, duration in [*STATES.values(), *ACTIONS.items()]:
        clips[clip] = render_clip(assets, clip, duration, rest)
        print(clip, flush=True)
    states = {
        state: {"clips": [clip], "weights": [1]} for state, (clip, _) in STATES.items()
    }
    states["idle"] = {
        "clips": ["breathe", "slow-blink", "ear-flick", "look-around"],
        "weights": [12, 2, 1, 1],
    }
    write_json(
        assets.parent / "pet-pack.json",
        {
            "schemaVersion": 1,
            "id": "cloud-kitten",
            "name": "小招 · 云团小白猫",
            "version": "1.0.1",
            "permissions": [],
            "clips": clips,
            "states": states,
            "actions": [
                {"id": clip, "clips": [clip], "priority": 1, "interruptible": True}
                for clip in ACTIONS
            ],
        },
    )
    files = []
    for file in sorted(assets.iterdir()):
        data = file.read_bytes()
        files.append(
            {
                "path": f"assets/{file.name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "bytes": len(data),
            }
        )
    write_json(
        assets.parent / "assets.manifest.json",
        {"schemaVersion": 1, "algorithm": "sha256", "files": files},
    )


if __name__ == "__main__":
    main()
