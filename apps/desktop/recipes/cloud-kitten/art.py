"""云团的原创分层原画。所有片段共享几何、材质、接地点与相机。"""

from math import cos, pi, sin

INK = "#494953"
FUR = "url(#fur)"


def path(d, fill="none", stroke=INK, width=1.7):
    return f'<path d="{d}" fill="{fill}" stroke="{stroke}" stroke-width="{width}"/>'


def oval(x, y, rx, ry, fill, stroke="none", width=1):
    return f'<ellipse cx="{x}" cy="{y}" rx="{rx}" ry="{ry}" fill="{fill}" stroke="{stroke}" stroke-width="{width}"/>'


def group(transform, art):
    return f'<g transform="{transform}">{art}</g>'


def shift(x, y, art):
    return group(f"translate({x} {y})", art)


def rotate(angle, x, y, art):
    return group(f"rotate({angle} {x} {y})", art)


def iris(x, y, lids, gaze):
    # 眼睑连续收拢。翡翠虹膜、高光与瞳孔随上下眼睑同步收缩。
    inside = oval(0, 0, 6.4, 8.5, "url(#eye)", INK, 1.7)
    inside += oval(gaze * 0.45, -0.8, 3.25, 6.4, "#323e49")
    inside += oval(-2, -3.6, 2.35, 2.55, "#fffdfa") + oval(2.2, 2.6, 0.9, 1, "#fff")
    inside += path("M-6.6 -2 Q-5 -10 1 -9 Q5 -9 6.6 -5", "none", INK, 2.2)
    return shift(
        x,
        y,
        group(f"scale(1 {1 - 0.95 * lids})", inside)
        + f'<g opacity="{lids}">{path("M-6 0 Q0 3 6 -1", width=1.6)}</g>',
    )


def head(p):
    ears = ""
    for x, direction in [(0, 1), (72, -1)]:
        ear = path("M-32 -13 Q-36 -23 -33 -40 Q-32 -44 -28 -41 Q-17 -35 -9 -23 Z", FUR)
        ear += path("M-29 -24 Q-31 -31 -30 -35 Q-23 -32 -18 -25 Z", "#efafb6", "none")
        ear += path("M-29 -23 l3 -4 1 4 4 -2", "none", "#fffaf5", 1.4)
        ears += group(
            f"scale({direction} 1)",
            rotate(p.ears * (0.8 if x else -0.55), -23, -20, ear),
        )
    face = path(
        "M-32 -17 Q-27 -28 -12 -29 Q0 -34 16 -28 Q30 -26 35 -11 "
        "Q39 -4 37 4 L41 7 L36 9 L39 12 Q35 17 30 18 Q23 29 5 30 "
        "Q-12 32 -25 24 Q-32 22 -37 17 L-34 14 L-40 12 L-36 8 L-39 6 Q-38 -6 -32 -17Z",
        FUR,
    )
    face += path(
        "M-32 16 Q-18 28 -1 27 Q18 29 31 17 Q23 29 5 30 Q-14 32 -26 23Z",
        "#d9dbe0",
        "none",
    )
    face += path("M-6 -27 Q-4 -31 2 -33 L0 -29 Q7 -33 11 -30", FUR, INK, 1.3)
    face += oval(-23, 11, 7, 3.1, "#f5cdd0") + oval(22, 10, 7, 3, "#f5cdd0")
    face += iris(-15, 1, p.lids, p.gaze) + iris(13, 0.3, p.lids, p.gaze)
    face += path(
        "M-6 10 Q-3 8 0 10 Q0 12 -3 13 Q-5 12 -6 10Z", "#cd8690", "#a56e79", 0.7
    )
    face += oval(-3, 16, 1.3 + p.mouth * 3.4, 0.5 + p.mouth * 6.1, "#975b67")
    face += path("M-3 13 Q-3 17 -7 16 M-3 14 Q-1 17 2 15", "none", INK, 1.1)
    for direction in [-1, 1]:
        face += group(
            f"scale({direction} 1)", path("M24 10 l13 -3 M24 13 l14 2", width=1)
        )
    return shift(
        67 + p.head_x,
        76 + p.head_y + p.crouch * 0.55,
        rotate(p.tilt, 0, 18, ears + face),
    )


def paw(x, y, px, py, near, pads=0):
    # 每条腿分别指定肩点与掌心。趾尖在支撑相锁定于地面。
    leg = path(
        f"M{x - 6} {y} Q{x - 7} {y + 8} {px - 7} {py - 2} Q{px - 9} {py + 5} {px - 2} {py + 6} "
        f"Q{px + 7} {py + 8} {px + 8} {py + 2} Q{px + 4} {py - 5} {x + 7} {y + 1}",
        FUR if near else "#e3e5e8",
    )
    leg += path(
        f"M{px - 3} {py + 5} q0 -2 1 -3 M{px + 1} {py + 5} q0 -2 1 -2.5",
        "none",
        "#a09aa5",
        0.9,
    )
    if pads > 0:
        pad = oval(px, py + 1, 3.1, 2.2, "#e6abb0")
        for dx, dy in [(-3.1, -1.7), (0, -3.1), (3.1, -1.9)]:
            pad += oval(px + dx, py + dy, 1.1, 1.3, "#e6abb0")
        leg += f'<g opacity="{pads}">{pad}</g>'
    return leg


def charm(x, y, scale=1):
    art = oval(0, 0, 4, 4.7, "#e8b05f", "#776048", 1)
    art += path("M-3 -1 Q0 1 3 -1 M0 1 v2", "none", "#a57946", 0.8)
    art += oval(-1.2, -1.9, 1.3, 0.9, "#ffedb5")
    return shift(x, y, group(f"scale({scale})", art))


def accessory(p):
    name, t, e = p.prop, p.phase, p.visibility
    if not name or e <= 0.00001:
        return ""
    swing = sin(4 * pi * t)
    if name == "yarn":
        x, y = 34 + 8 * swing, 129
        art = path("M0 5 Q11 12 15 5 T27 5", "none", "#d68d86", 1.4)
        art += rotate(
            32 * swing,
            0,
            0,
            oval(0, 0, 9, 8.5, "#e9a59b", "#936b72", 1.2)
            + path(
                "M-6 -5 Q0 -2 5 5 M-7 -2 Q-1 0 3 7 M0 -7 Q2 -3 7 0 M-6 4 l4 3",
                "none",
                "#bd777a",
                1.2,
            ),
        )
    elif name == "box-peek":
        x, y = 81, 118
        art = path("M-36 -8 L0 -14 L34 -8 L32 13 L0 20 L-31 13Z", "#cf996d", "#886856")
        art += path(
            "M-36 -8 L-44 -3 L-10 6 L0 0 L10 6 L42 -2 L34 -8 L0 -2Z",
            "#e8bd8e",
            "#906f5b",
            1.1,
        )
        art += path("M0 1 v16 M-26 2 l8 2", "none", "#a67758", 1)
    elif name == "keys":
        x, y = 75, 132
        art = path("M-23 -5 L20 -5 L25 3 L-27 3Z", "#89bcb4", "#506c71", 1.3)
        art += path("M-18 -2 h9 m3 0 h9 m3 0 h10", "none", "#eaf4e9", 1.5)
    elif name == "fish-snack":
        x, y = 59, 108 + 1.8 * swing
        art = path(
            "M-8 0 Q-3 -9 5 -2 L10 -6 L9 3 L4 1 Q-2 8 -8 0Z", "#edb58e", "#996e60", 1
        )
        art += oval(-4, -1, 1, 1, INK)
    elif name == "bell-nudge":
        x, y = 53 + 2 * swing, 106
        art = rotate(18 * swing, 0, -5, charm(0, 0, 1.8))
    elif name == "butterfly":
        x, y = 31 + 9 * swing, 72 + 8 * cos(4 * pi * t)
        art = rotate(
            15 * swing,
            0,
            0,
            path(
                "M0 0 Q-10 -18 -12 -5 Q-12 0 -6 1 Q-10 9 -4 7Z", "#e7a9bd", "#9e788d", 1
            )
            + path("M0 0 Q6 -13 10 -8 Q14 -3 5 2 Q9 6 4 7Z", "#eac895", "#ac876e", 1)
            + path("M-2 5 L2 -4", width=1.5),
        )
    elif name == "feather-play":
        x, y = 35 + 5 * swing, 98 - 8 * swing
        art = rotate(
            25 * swing,
            0,
            0,
            path(
                "M0 4 Q-12 -2 -6 -15 Q1 -12 2 -5 L0 -7 Q4 -3 0 4Z",
                "#9bc5bd",
                "#5c817f",
                1,
            )
            + path("M-5 -11 Q-2 -1 2 10", width=1),
        )
    elif name == "paper-rustle":
        x, y = 40, 129
        art = rotate(
            6 * swing,
            0,
            0,
            path("M-12 -1 L-5 -6 L12 -3 L6 4Z", "#f0d9a9", "#9c8970", 1.1)
            + path("M-7 -1 L6 -2 M-2 -4 l4 1", width=0.8),
        )
    elif name == "heart":
        x, y = 37, 67 - 8 * e
        art = path(
            "M0 5 C-14 -2 -7 -10 -1 -5 C4 -15 14 -7 0 5Z", "#e8a5a9", "#b77889", 1
        )
    else:
        x, y = (24, 46) if name == "star" else (119, 69)
        art = path(
            "M0 -8 Q1 -2 6 0 Q2 1 0 8 Q-1 2 -6 0 Q-2 -1 0 -8Z", "#f0ca81", "#b89465", 1
        )
        art += shift(10, -8, oval(0, 0, 1.6, 1.6, "#e8be80"))
    return (
        f'<g opacity="{e}">{shift(x, y, group(f"scale({0.65 + 0.35 * e})", art))}</g>'
    )


def svg(p):
    cy = p.crouch
    tail = path(
        "M103 117 C124 119 129 108 128 97 C128 88 134 83 140 88 C148 95 141 114 135 123 "
        "Q125 139 104 132Z",
        "url(#tail)",
    )
    tail += path("M132 92 Q135 85 139 91", "none", "#fffdf5", 2)
    animal = rotate(-p.tail, 109, 122, tail)
    animal += paw(96, 112 + cy * 0.5, 97 - p.step, 125, False)
    animal += paw(79, 104 + cy * 0.5, 78 + p.step, 127 - p.right, False)
    body = path(
        "M54 99 C58 81 80 80 98 88 C113 92 122 107 119 119 "
        "Q119 134 102 134 L72 133 Q55 129 55 117 L51 118 L53 111 L49 112Z",
        "url(#body)",
    )
    body += path("M98 131 Q91 128 94 121 Q97 113 106 113", "none", "#b8b6c1", 1.2)
    body += oval(99, 130, 10, 4.6, "#f8f6f4", INK, 1.2)
    body += path("M93 132 l1 -2 m3 3 1 -2", "none", "#aca5ad", 0.9)
    animal += group(f"translate(0 134) scale(1 {1 - cy / 50}) translate(0 -134)", body)
    bib = path(
        "M52 94 Q70 104 86 92 Q84 101 72 104 L63 106 L65 102 Q55 101 52 94Z",
        "#78b4a8",
        "#526e70",
        1.4,
    )
    bib += path(
        "M78 100 Q87 99 89 103 L84 105 L81 111 L77 105Z", "#86bfb1", "#526e70", 1
    )
    animal += shift(0, 3 + cy * 0.5, bib + charm(66, 105))
    animal += head(p)
    animal += paw(
        61,
        110 + cy * 0.47,
        61 + p.reach + p.step,
        130 - p.left,
        True,
        min(1, max(0, (p.left - 16) / 14)),
    )
    animal += paw(88, 111 + cy * 0.45, 87 - p.step, 130 - p.right, True)
    animal = shift(0, -p.lift, rotate(p.roll, 81, 94, animal))
    shadow = oval(84, 137, 31 - p.lift * 0.27, 3.3, "#696177")
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 160" width="256" height="256" stroke-linejoin="round" stroke-linecap="round">
    <defs>
    <linearGradient id="fur" x2=".35" y2="1" gradientUnits="objectBoundingBox"><stop stop-color="#fffdf7"/><stop offset=".65" stop-color="#fdfbf6"/><stop offset="1" stop-color="#e9e8ec"/></linearGradient>
    <linearGradient id="body" x2=".8" y2="1"><stop stop-color="#fffdf8"/><stop offset=".66" stop-color="#f3f2ef"/><stop offset="1" stop-color="#d5d7df"/></linearGradient>
    <linearGradient id="tail" x2="1" y2=".7"><stop stop-color="#d1d5dd"/><stop offset=".55" stop-color="#eeedef"/><stop offset="1" stop-color="#fffaf1"/></linearGradient>
    <linearGradient id="eye" x2=".15" y2="1"><stop stop-color="#416f72"/><stop offset=".66" stop-color="#76b7aa"/><stop offset="1" stop-color="#bce2c7"/></linearGradient>
    </defs><g opacity=".16">{shadow}</g>{animal}{accessory(p)}</svg>"""
