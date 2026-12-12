import { at, coat, gold, group, line, mirror, oval, path, skin, white } from "./ink.mjs";
import { wrist } from "./motion.mjs";

function hand(style) {
  if (style === "wave") return group("translate(0 3) rotate(170) scale(1.15)",
    path("M-6 4Q-13-1-9-6Q-8-8-6-4L-6-11Q-4-16-2-11V-7L-1-14Q1-17 3-13V-8L5-12Q8-14 8-10L7-4Q11-10 11-4Q9 2 6 5Z", skin, 1.6),
    oval(1, -1, 4, 2.6, "#ffad91"));
  if (style === "heart") return group("rotate(-6)",
    path("M-4 7Q-10 3-6-3L-9-10Q-7-15-2-8Q1-18 5-12L3-6Q10-6 8 2L5 7Z", skin, 1.7),
    line("M-3-3L2-7M2-2L6-3", 1.3, "#c46852"));
  return path("M-8-2L8-2Q10 8 4 10L-3 10Q-9 9-8-2Z", skin, 1.7) +
    line("M-3 7V9M2 7V9", 1.2, "#bf5a45");
}

function flower(color) {
  return path("M0-3C2-7 7-4 4-1C9-1 6 5 3 3C3 8-3 8-3 3C-7 5-9-1-4-1C-7-5-2-7 0-3Z", color) +
    oval(0, 0, 1.4, 1.4, gold);
}

export function sleeve(species, c, side, p) {
  const { x, y, palm } = wrist(side, p);
  // 肩、肘、腕分开定位。手腕靠近身体时屈肘，抬手时保留自然下垂的上臂。
  const raised = Math.max(0, Math.min(1, (48 - y) / 52));
  const elbowX = Math.max(34, 32 + (x - 32) * 0.45) + Math.max(2, Math.min(6, 36 - x)) * raised;
  const elbowY = 38 - 22 * raised ** 2 + Math.min(0, y + 10) * 0.36;
  const upper = "M31 18Q" + (elbowX + 1) + " 20 " + elbowX + " " + elbowY;
  const angle = -Math.atan2(x - elbowX, y - elbowY) * 180 / Math.PI;
  const length = Math.max(13, Math.hypot(x - elbowX, y - elbowY) - 2);
  const cuff = species === "cat" ? "#ffc47c" : species === "monkey" ? "#a82224" : "#236971";
  const hem = "M-12 0Q-10-13 2-12Q12-12 13 0L16 " + length +
    "Q1 " + (length + 6) + " -15 " + length + "Z";
  const handAngle = palm === "wave" ? -angle - 146 + p.beat * 16 : palm === "heart" ? -angle : 0;
  const forearm = at(elbowX, elbowY, angle);
  return group(mirror(side),
    line(upper, 27), group(forearm, path(hem, coat, 2.3)),
    line(upper, 23, c.coat[1]), group(forearm,
      path(hem, c.coat[1]),
      path("M-9-2Q-6-7 0-7L-2-4Q5-5 10-1Q0-4-7 2Z", c.coat[2]),
      line("M5-6Q9-4 10 1", 2.4, c.coat[0]),
      path("M-11 0Q-6 4-8 " + (length - 1) + "L-14 " + (length - 1) + "Z", c.coat[2]),
      group(at(0, length),
        group(at(0, palm === "heart" ? 7 : 3, handAngle), hand(palm)),
        path("M-15-5Q0-2 16-5L16 1Q0 7-15 1Z", cuff, 1.6),
        line("M-13-3Q0 0 13-3", 1.1, species === "cat" ? white : gold),
        group(at(4, -13, 9), flower(c.trim)))));
}
