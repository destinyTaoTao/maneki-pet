import { at, bell, both, brass, cloud, coat, gold, group, line, mirror, oval, path, ruby, white, url } from "./ink.mjs";

// 坐标相对两肩之间。尾巴先于躯干绘制，转身后移到前景。
export function tail(species, p) {
  const root = p.back ? -1 : 1;
  const turn = 1 - Math.abs(p.turn) * 0.68;
  if (species === "cat") {
    return group(at(-30 * root, 62, p.tail * 12) + " scale(" + root * turn + " 1)",
      path("M12 0C-39 15-48-15-31-30C-17-45-39-62-55-49C-88-23-67 38 12 20Z", url("hair"), 2.5),
      path("M-60-44Q-40-34-41-15Q-37-24-30-30C-18-44-39-59-54-48Z", "#fff4d6"),
      path("M-68-26Q-53-28-43-16L-43-9Q-56-17-68-14ZM-65-4Q-55-9-41-3L-38 2Q-52 0-59 8ZM-43 17L-35 6-29 9-32 21Z", "#bb402e"),
      path("M-61 4Q-38 25-4 13L0 19Q-40 31-61 4", "#9a371b5c"),
      line("M-47-47Q-43-49-38-47", 2.5, white));
  }
  if (species === "monkey") {
    const curl = "M-4 9C49 29 30-8 41-35C58-74 104-34 80-14C67-3 50-19 63-28";
    return group(at(27 * root, 57, p.tail * 11) + " scale(" + root * turn + " 1)",
      line(curl, 16), line(curl, 11, "#703430"),
      line("M39-25C48-70 91-48 86-26", 2, "#ba6a4c"),
      line("M57-21Q61-30 64-27", 2.5, "#a55842"));
  }
  return group(at(24 * root, 69, p.tail * 11) + " scale(" + root * turn + " 1)",
    path("M0-4Q34 49 61 21L69 29Q43 71-6 21Z", "#2c928a", 2.3),
    path("M4 14Q35 56 62 32Q36 65 3 28Z", "#ffecc4", 1.2, "#216662"),
    line("M15 13L9 22M27 22L21 31M39 26L35 35M53 26L51 32", 1.5, "#146168"),
    group(at(61, 26, 8 * p.tail),
      path("M-5 8C-18-3-11-19 0-20L-2-13Q13-13 17-30Q25-26 22-17Q29-22 29-26C42-4 21 12-5 8Z", "#87e0c1", 2.3),
      path("M-4 4Q-6-6 4-7Q21-13 17-23Q25-19 19-11L27-16Q25-5 16-2Q20 1 23 0Q9 8-4 4Z", "#eceec2")));
}

function tunic(c) {
  return path("M-27-5Q0-15 27-5Q38 5 40 29L53 69Q3 84-53 69L-40 29Q-38 5-27-5Z", coat, 2.5) +
    path("M-34 11L-20 5Q-42 39-34 64L-26 71-51 67ZM31 7L50 67 37 70Q39 47 31 39Z", c.coat[2]) +
    line("M-49 64Q0 77 49 64", 1.4, c.seam);
}

function skirt() {
  return path("M-37 57L-46 81Q0 97 46 81L36 57Z", url("plum"), 2.4) +
    both(s => group(mirror(s),
      path("M8 67L12 67L21 86L11 87ZM23 70L27 66L36 82L29 84Z", "#2b1524"),
      line("M0 83Q24 84 43 77", 1.5, "#eeac70")));
}

function buckles(count, color) {
  return Array.from({ length: count }, (_, i) => group(at(0, 32 + 16 * i),
    both(s => group(mirror(s), oval(8, 0, 4.6, 4.4, color, 1.3), oval(9, -1, 1, 1, gold))),
    path("M-6-2Q0-4 6-2L8 1Q7 4-7 2Z", brass, 1.25))).join("");
}

function catCoat(c, p) {
  return skirt() + tunic(c) + (p.back ? "" :
    both(s => group(mirror(s),
      path("M21 45L37 42L40 58L24 61Z", white, 1.4, c.seam),
      path("M20 43L38 40L38 44L30 50L20 48Z", "#ffce94", 1.1, c.seam),
      oval(30, 48, 2.4, 2.1, ruby, 0.9, c.seam))) +
    line("M0 16V72", 1.25, c.seam) + buckles(3, "#ba673b")) +
    path("M-38 0Q-41-19 0-16Q41-19 38 0L0 25Z", white, 2.1) +
    path("M-35-3Q0-19 35-3L0 20Z", c.trim, 1.5, c.seam) +
    line("M-29-2L0 14L29-2", 2.3, "#fff1c5") +
    (p.back ? "" : group(at(0, 18, p.follow * 4),
      path("M0-3C-20 0-20 14-17 18L-2 10L0 3L5 11L16 16Q20 1 0-3Z", "#e65529", 1.8),
      path("M-3 1L-13 5L-1 7L13 6Z", "#b5351d")));
}

function satchel(p) {
  return group(at(22, 52, -10 + p.follow * 6),
    path("M-20-9Q-20-14-14-14L14-14L20-10L22 12Q21 18 16 19L-16 19Q-20 18-20 13Z", "#bc582b", 2),
    path("M-20-9H16V15Q15 19 11 19H-15Q-20 17-20 13Z", "#ffe4ae", 1.6),
    path("M-20-11L-14-14H13L17-10L-1 5L-20-7Z", "#fff3d8", 1.7),
    line("M-18 15L-8 3M14 15L5 5", 1.2, "#e8a976"),
    oval(-1, 3, 4.7, 4.7, ruby, 1.4),
    path("M-1-1L0 2L3 3L0 4L-1 7L-2 4L-5 3L-2 2Z", gold));
}

function monkeyJacket(c, p) {
  return both(s => group(mirror(s),
    path("M-4 55Q19 41 35 55C51 81 33 96 8 85Q2 84 0 77Z", url("plum"), 2.3),
    line("M28 73L26 78M13 75L12 78", 1.7))) +
    tunic(c) +
    path("M-3 0L14 2L29 73Q8 81-9 74L-17 70Z", white, 1.8) +
    (p.back ? "" : buckles(3, "#f2752a") +
      path("M-22-5L-12-10L33 40L24 49Z", "#ffd78e", 1.8) +
      group(at(10, 24, 47), path("M-4-8H4V8H-4Z", brass, 1.6), line("M0-4V4", 2, "#9d5825")) +
      satchel(p));
}

function dragonRobe(c, p) {
  return skirt() + tunic(c) +
    path("M-49 62Q-41 59-41 50Q-27 54-24 44Q-9 40-9 58H10Q13 31 25 45Q31 52 42 48Q42 55 49 57L51 68Q0 83-51 68Z", c.shade, 1.4, "#ffcf79") +
    both(s => group(mirror(s), line("M14 61Q12 49 21 50Q32 52 25 59Q21 61 19 57M37 61Q41 55 45 60", 1.6, gold))) +
    path("M-4 12H5L9 73H-8Z", white, 1.7) +
    (p.back ? "" : group(at(0, 28, p.follow * 7),
      cloud(0, 0, 0.8), line("M0 3V9", 2),
      path("M0 5Q-15 23 0 24Q15 23 0 5Z", "#41c495", 1.7), oval(-2, 14, 2, 3, "#effcb2"))) +
    group(at(0, 1, p.follow * 2),
      path("M3 6L22 1Q27 30 32 39L16 45Q8 31 3 6Z", "#ffdbad", 1.9),
      line("M17 43L19 47M21 41L23 46M25 40L27 44M29 39L31 43", 2, "#f4b276"),
      path("M-38 10Q-45-11-28-15L32-13Q44-7 37 8Q2 16-29 7Z", white, 2.2),
      path("M-27 6L13-8L5 2L29 6Q13 4-7 9Z", "#f2bb90"),
      line("M-34 5Q-15-10 10-11", 1.2, "#d88469"));
}

export function costume(species, c, p) {
  const jacket = species === "cat" ? catCoat(c, p) : species === "monkey" ? monkeyJacket(c, p) : dragonRobe(c, p);
  return jacket + (p.back ? "" : group(at(0, species === "dragon" ? 15 : 8), bell(10 * p.follow)));
}

export function step(species, side, p) {
  const leg = Math.max(0, side * p.stride) + (side < 0 ? p.stance : 0);
  const front = 1 - Math.abs(p.turn) * 0.5;
  // 膝盖从髋部向脚尖弯曲；支撑脚的鞋底在屈膝时仍然着地。
  const hip = (species === "dragon" ? 15 : 19) * front;
  const x = hip + leg * 21 - (side === 1 ? p.stance * 5 : 0);
  const y = 124 - p.crouch - leg * 14;
  const angle = -4 - leg * 24;
  const sole = species === "dragon" ? "#304259" : url("boot");
  const legBone = "M" + hip + " 65Q" + (x + 4 * leg) + " 95 " + x + " " + y;
  return group(mirror(side), line(legBone, 23), line(legBone, 18, "#402331"),
    group(at(x, y, angle),
      path("M-12-8L11-8L12 2Q19 7 15 15Q11 19-11 17Q-16 14-12-8Z", sole, 2.3),
      path("M-13 10Q2 14 16 10V15Q12 19-13 16Z", "#2d1824", 1.7),
      line("M-11-5Q0 0 11-5", 3.7, species === "cat" ? white : gold),
      p.back ? "" : line("M-4-2L5 4M5-2L-4 4M6 7L10 7", 1.8, "#ffd89a"),
      species === "cat" ? oval(0, -5, 4, 3, brass, 1.1) :
        species === "dragon" ? cloud(0, -5, 0.44) : line("M-6-9L3-5M3-9L-6-5", 1.6, white)));
}
