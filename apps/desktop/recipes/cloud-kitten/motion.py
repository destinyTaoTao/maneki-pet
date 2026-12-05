"""云团：相对同一站姿的关节位移。坐标为 160×160 原画单位，角度为度。"""

from dataclasses import dataclass
from math import pi, sin


@dataclass
class Pose:
    head_x: float = 0
    head_y: float = 0
    tilt: float = 0
    gaze: float = 0
    lids: float = 0
    mouth: float = 0
    ears: float = 0
    tail: float = 0
    crouch: float = 0
    left: float = 0
    right: float = 0
    reach: float = 0
    step: float = 0
    lift: float = 0
    roll: float = 0
    prop: str = ""
    visibility: float = 0
    phase: float = 0


# 每段按动作节拍定时。wave 同时是桌宠单击回应的既有入口。
ACTIONS = {
    "wave": 2,
    "stretch": 3,
    "knead": 3,
    "rub-face": 2.5,
    "scratch-ear": 2.5,
    "paw-lick": 2.5,
    "yawn": 3,
    "head-tilt": 2,
    "look-around": 3,
    "slow-blink": 3,
    "ear-flick": 2,
    "tail-swish": 2.5,
    "sniff": 2,
    "loaf": 4,
    "jump": 2,
    "roll-over": 3,
    "back-arch": 2.5,
    "tiptoe": 3,
    "shake-fur": 2,
    "paw-tap": 2,
    "tail-chase": 2.5,
    "yarn": 3,
    "box-peek": 3.5,
    "butterfly": 3,
    "fish-snack": 3,
    "bell-nudge": 2.5,
    "feather-play": 3,
    "paper-rustle": 3,
    "nose-boop": 2,
    "star-gaze": 3.5,
}
STATES = {
    "idle": ("breathe", 4),
    "thinking": ("ponder", 3),
    "working": ("type", 3),
    "waiting_input": ("listen", 3),
    "celebrating": ("cheer", 2.5),
    "error": ("startle", 2.5),
    "sleeping": ("doze", 6),
}


def ease(t):
    t = min(1, max(0, t))
    return t * t * (3 - 2 * t)


def pose(clip, t):
    # 同一个接缝姿态；进出段保持零速度。中段保留足够时间读出表演。
    e = ease(t / 0.24) * ease((1 - t) / 0.25)
    sway = sin(2 * pi * t)
    beat = sin(4 * pi * t)
    taps = sin(8 * pi * t)
    p = Pose(tail=3 * sway * e, head_y=-0.7 * e, phase=t)
    if clip == "breathe":
        p.crouch, p.lids = 1.6 * e, max(0, 1 - abs(t - 0.7) / 0.055) ** 2 * e
    elif clip in ("type", "knead", "tiptoe"):
        amplitude = {"type": 11, "knead": 8, "tiptoe": 15}[clip]
        p.left, p.right = (
            amplitude * (0.5 + 0.5 * taps) * e,
            amplitude * (0.5 - 0.5 * taps) * e,
        )
        p.crouch, p.tilt = (7 if clip != "tiptoe" else -3) * e, 4 * beat * e
        p.step = (5 if clip == "tiptoe" else 1) * beat * e
        if clip == "type":
            p.prop = "keys"
    elif clip in ("wave", "paw-tap", "rub-face", "paw-lick", "scratch-ear"):
        height, reach, tilt = {
            "wave": (29, -9, -7),
            "paw-tap": (12, -16, -5),
            "rub-face": (39, 6, -12),
            "paw-lick": (29, 8, 9),
            "scratch-ear": (46, 2, -19),
        }[clip]
        p.left = (
            height
            + (5 if clip != "paw-tap" else 10)
            * (taps if clip == "scratch-ear" else beat)
        ) * e
        p.reach = (reach + (7 * beat if clip == "wave" else 0)) * e
        p.tilt, p.head_y = (
            tilt * e,
            (6 if clip in ("rub-face", "paw-lick", "scratch-ear") else -2) * e,
        )
        p.lids = (0.85 if clip in ("rub-face", "scratch-ear") else 0.25) * e
        p.mouth = (0.6 + 0.35 * taps) * e if clip == "paw-lick" else 0
    elif clip in ("loaf", "doze", "stretch", "back-arch"):
        p.crouch, p.head_y, p.reach, p.lids, p.tilt = {
            "loaf": (15, 6, 2, 0.8, -3),
            "doze": (18, 9, 1, 1, 10),
            "stretch": (-5, 23, -18, 0.9, -12),
            "back-arch": (-12, 6, -4, 0.3, 8),
        }[clip]
        p.crouch *= e
        p.head_y *= e
        p.reach *= e
        p.lids *= e
        p.tilt *= e
        p.tail = (-21 if clip in ("doze", "loaf") else 22) * e
    elif clip in ("ponder", "head-tilt", "look-around", "listen", "star-gaze"):
        p.tilt = {
            "ponder": 12,
            "head-tilt": -21,
            "look-around": 12 * sway,
            "listen": -11,
            "star-gaze": -14,
        }[clip] * e
        p.gaze = (4 * sway if clip == "look-around" else -2.8) * e
        p.head_x = (6 * sway if clip == "look-around" else -2) * e
        p.head_y = -4 * e
        p.ears = (13 + 4 * beat) * e if clip == "listen" else 3 * e
        if clip == "ponder":
            p.right = 29 * e
        elif clip == "listen":
            # 伸到身体轮廓外再收回，抬爪招手的姿态在小窗口里也能看清。
            p.left = (27 + 5 * beat) * e
            p.reach = (-23 + 6 * beat) * e
        elif clip == "star-gaze":
            p.prop = "star"
    elif clip in ("jump", "cheer", "startle"):
        # 先压低重心，起跳收爪，再缓冲落地。
        air = sin(pi * min(1, max(0, (t - 0.24) / 0.48))) ** 2
        p.lift = (24 if clip == "jump" else 15) * air
        p.crouch = 8 * e * (1 - air) - 4 * air
        p.left, p.right = 12 * air, (16 if clip == "cheer" else 10) * air
        p.ears, p.mouth = (-24 if clip == "startle" else 7) * e, 0.7 * e
        p.tail = 24 * e
        if clip == "cheer":
            p.prop = "sparkles"
    elif clip in ("roll-over", "tail-chase"):
        if clip == "roll-over":
            p.roll = -360 * ease((t - 0.16) / 0.68)
            p.lift, p.crouch, p.lids = 9 * e, 12 * e, 0.75 * e
        else:
            p.tilt, p.head_x, p.gaze = 25 * e, 9 * e, 4 * e
            p.roll, p.tail, p.right = 10 * beat * e, (25 + 11 * beat) * e, 20 * e
    elif clip in (
        "yawn",
        "slow-blink",
        "ear-flick",
        "tail-swish",
        "shake-fur",
        "sniff",
        "nose-boop",
    ):
        if clip == "yawn":
            p.lids, p.mouth, p.tilt, p.head_y = 0.98 * e, e, -9 * e, -4 * e
        elif clip == "slow-blink":
            p.lids, p.head_y = e, 2 * e
        elif clip == "ear-flick":
            p.ears, p.gaze = 24 * beat * e, -2 * e
        elif clip == "tail-swish":
            p.tail, p.gaze = 35 * beat * e, 3 * e
        elif clip == "shake-fur":
            p.tilt, p.roll, p.tail, p.lids = (
                16 * taps * e,
                -5 * taps * e,
                -19 * taps * e,
                0.95 * e,
            )
        elif clip == "sniff":
            p.head_x, p.head_y, p.mouth, p.reach = (
                -6 * e,
                (8 + 3 * taps) * e,
                0.2 * e,
                -5 * e,
            )
        else:
            p.head_y, p.tilt, p.lids, p.prop = -5 * e, 6 * e, 0.85 * e, "heart"
    else:
        p.prop = clip
        if clip == "box-peek":
            p.crouch, p.head_y, p.ears = 12 * e, (3 + 5 * beat) * e, 9 * e
        elif clip == "fish-snack":
            p.head_y, p.mouth, p.left = (
                (6 + 3 * taps) * e,
                (0.6 + 0.35 * taps) * e,
                24 * e,
            )
        elif clip == "bell-nudge":
            p.head_x, p.head_y, p.tilt = (-7 - 3 * beat) * e, 8 * e, -10 * e
        elif clip in ("yarn", "butterfly", "feather-play", "paper-rustle"):
            p.left = (
                {"yarn": 12, "butterfly": 32, "feather-play": 25, "paper-rustle": 7}[
                    clip
                ]
                * (0.75 + 0.25 * beat)
                * e
            )
            p.reach, p.gaze, p.tilt = -15 * e, -3 * e, (-8 + 5 * beat) * e
            p.head_y = (-5 if clip in ("butterfly", "feather-play") else 7) * e
        else:
            raise ValueError(clip)
    p.visibility = e
    return p
