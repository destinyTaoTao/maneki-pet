import { at, both, brass, cloud, gold, group, hair, line, mirror, oval, path, url, white } from "./ink.mjs";
import { expression } from "./expression.mjs";

function catEar(side, flick) {
  return group(mirror(side), group(at(47, -38, 7 * flick),
    path("M-33-13Q-15-36 12-47Q22-51 23-40Q30-8 20 15Z", hair, 2.7),
    path("M-12-20Q3-35 16-36Q20-17 14 1Z", "#d0593d", 1.4, "#b95131"),
    path("M-3-20Q5-31 13-32Q14-22 12-13L17-15Q19-5 11-1L2-6Z", "#ffaaa0"),
    path("M-6-16Q-1-17 4-13L2-19Q14-15 12-7L18-10Q20-2 14 0L17 5L-5 4Z", "#ffeed0", 1, "#c95932"),
    path("M-3-38L4-44Q4-39 9-36Q5-36 4-32Z", "#d25528")));
}

function monkeyEar(side, flick) {
  return group(mirror(side), group(at(75, 16 - flick * 3, -9),
    oval(0, 1, 22, 23, hair, 2.5),
    oval(1, 1, 15, 16, "#ffad94", 1.5),
    path("M-8-1Q1-13 10-5Q7-10-2-12Q-12-8-8-1", "#d65f52"),
    path("M-6 7Q3 13 9 4Q6 14-5 12Z", "#ffd4af")));
}

function dragonEar(side, flick) {
  return group(mirror(side), group(at(58, 16, -10 - flick * 7),
    path("M0 2Q18-7 35 0C26 2 26 9 27 15Q18 10 13 23Q7 18 1 17Z", "#a6edcf", 2.1),
    path("M2 6Q18-1 30 1Q20 6 14 18Q12 11 2 12Z", "#66bcad"),
    line("M1 5Q18-2 31 0M1 6Q21 2 25 13M1 7Q10 8 13 19", 1.6, "#ffe8a8")));
}

function antler(side) {
  return group(mirror(side), group(at(42, -41, 8),
    path("M-7 3C-9-11 7-13 0-28C-9-35 0-44 6-38Q15-29 10-19C24-25 20-11 7-10C2-7 4-1 4 4Z", brass, 2.3),
    path("M7-17C-1-13-13-22-9-28Q-6-32-3-27Q-1-21 5-23Z", brass, 1.6, "#794025"),
    line("M1-36Q7-32 6-29M-6-25L-4-22M-3-6Q-2-11 2-13", 2.1, white)));
}

// 马尾根部随头部转动，发梢在动作换向时稍后跟上。
function ponytail(p) {
  return group(at(34, -51, 7 * p.follow),
    path("M-6 3C-4-38 38-39 49-21C67-15 78 11 66 30Q63 40 68 41Q61 44 56 38C67 65 37 80 51 86Q42 93 32 80Q25 91 15 89L24 78Q8 79 0 62Z", hair, 2.7),
    path("M6-11Q22-33 42-21Q26-25 14-12Q54-25 67 7Q49-9 36-4L8 13Z", "#b5654666"),
    path("M40 23Q59 33 57 51Q55 47 49 44Q54 65 37 70Q45 77 42 82Q21 73 31 50Z", "#3317299e"),
    line("M65 27Q70 12 59 1M56 36Q45 29 47 14M27-29Q15-41 4-29", 1.5),
    path("M15-20Q22-26 32-24L26-20 24-17Z", "#e49b6e77"),
    oval(43, -11, 4, 1.7, "#e8987477"));
}

function ribbon(p) {
  return group(at(37, -53, 19 + p.follow * 4),
    path("M5 3Q42 10 49 43L36 37L28 53Q32 18 2 14Z", url("silk"), 2),
    path("M-2-3Q-19-19-30-13Q-34 0-28 12Q-21 17-4 6L1 6Q18 21 33 13Q40-2 33-15Q23-20 4-5Z", url("silk"), 2.2),
    path("M6 2Q16-4 26-3L16 0L27 7Q16 8 6 2M-6 1L-20-4L-17 0L-24 3Z", "#b22520"),
    path("M-5-5Q0-9 6-4L7 4Q2 9-6 5Z", url("silk"), 1.9),
    line("M-25-10L-21-11M11-7Q20-13 27-13M36 27L40 32", 2, "#ffb36a"));
}

function locks(side, p) {
  return group(mirror(side), group(at(49, 7, 2 * side * p.follow),
    path("M-38 2C-20-25 14-26 29-7Q40 7 33 29L40 21C46 51 25 58 39 78Q44 85 45 76C54 97 29 104 29 113Q25 131 40 119C45 146 12 149 4 137Q-2 150-24 132Q-40 96-38 2Z", url("sea"), 2.6),
    path("M4 39C44 61 2 88 16 115Q24 124 29 111Q25 130 15 133Q-4 134 1 106Q-7 120-1 130Q-21 120-8 87Z", "#25637c"),
    path("M23 62Q27 91 41 84Q37 93 24 106Q12 90 23 62M0 131Q20 148 33 128Q26 146 0 137Z", "#68ccb4"),
    line("M31 26Q17 42 28 57M15 64C17 89 0 98 11 116M6 132Q22 139 29 122", 1.6, "#1c3450"),
    line("M18 116Q21 121 23 118M28 95L34 88M10 141Q22 145 32 137", 2.5, "#aeffdc")));
}

function sideBraid(side, p) {
  return group(mirror(side), group(at(53, 26, p.follow * side * 3),
    path("M-2-13Q27 1 16 17Q26 27 13 41Q17 57 4 67Q-9 59-12 45Q-22 41-17 22Z", hair, 2),
    line("M14 18Q9 21 6 29M-12 27Q3 32 9 43M-8 37Q-2 41 1 48", 1.6),
    path("M6 27Q20 16 10 12Q9 24 6 27M-9 31Q-3 35 2 45L-7 39Z", "#547192"),
    group(at(3, 48, 11 + 7 * side * p.follow),
      path("M0 4Q7 5 5 10L8 21Q1 25-7 21L-4 9Q-7 4 0 4Z", "#58c3b1", 1.5),
      line("M-3 11H4M0 13V21", 1.2, "#177376"), cloud(0, 1, 0.78))));
}

function leaves() {
  return group(at(41, -28, -11),
    path("M0 0Q-11-14-21-4Q-9 9 0 3Q11 7 17-13Q1-14 0 0Z", "#8aaa24", 1.9, "#663c1c"),
    path("M0 0Q1-12 15-12L6-7ZM-4-2Q-10-8-17-4Z", "#c4df4e"),
    line("M-15-3L0 2L12-8", 1.4, "#59701d"),
    oval(-1, 2, 2.3, 2.3, gold, 1, "#803123"));
}

function orangeBangs(c, p) {
  return group(at(0, 0, p.follow * 1.4),
    path("M-72 4Q-74-53-20-63Q-2-70 10-64Q68-59 73-8Q78 0 85-2Q80 8 67 7Q70 15 80 15C64 27 40 11 34-10Q32-2 36 6Q20 2 12-8Q12 4 2 10Q-10 2-13-7Q-17 3-34 5L-30-5Q-48 20-63 15Q-69 27-86 16Q-78 17-72 4Z", hair, 2.1),
    path("M16-23Q27-2 33 0L31-12Q41 11 61 13Q51 7 49-6Q55 1 63 0Q53-10 54-25Z", "#ffeac1"),
    path("M-66 7Q-48 6-39-15L-45 4Q-49 10-65 12M-22 0Q-14-11-17-34Q-7-10 0 6Q-11 1-14-9Z", "#e472326e"),
    line("M-32-47Q-30-59-9-60M-8-54Q-7-40-13-32M10-60Q27-56 30-40M24-23Q24-9 32-3M-49-30Q-48-14-58-3M-19-22Q-21-8-30 1", 1.3, c.strand),
    path("M-60-31Q-54-37-41-38Q-33-34-45-32L-59-26ZM-63-18L-53-21Q-43-21-49-17L-62-13ZM49-26Q62-25 64-17L51-20Z", "#cb5529"),
    path("M-46-41Q-28-31-13-40L-15-31Q-31-26-41-33ZM-9-40L-1-43 0-37-8-34ZM11-47Q24-51 31-46L25-42 15-41Z", c.shine),
    oval(-44, -36, 2, 2, white), oval(8, -43, 1.8, 2.8, c.shine),
    leaves());
}

function cocoaBangs(c, p) {
  return group(at(0, 0, p.follow * 1.5),
    path("M-66 8Q-79-32-37-54C-17-67 4-70 28-59Q71-48 70-6Q72 18 56 16Q60 8 55 4C49 16 39 13 36 11Q44 8 37 1Q26-5 25-21C20 1 10 6-4 6Q-20 7-37-6Q-44 5-56 2L-63 14Z", hair, 2.2),
    path("M-30-19Q-24 2-2 2Q7 2 12-4Q-19 0-18-27ZM29-20Q33 3 49 3Q34-7 29-20", "#391827aa"),
    path("M-19-46C-43-65-12-95 5-81C15-71 5-65-3-69Q4-74-3-77C-17-82-34-59-9-47Z", hair, 1.9),
    line("M-22-47Q-29-39-24-27M3-47Q16-37 13-22Q12-14 5-15M-50-19Q-53-29-46-39M37-34Q41-15 54-11", 1.5, c.strand),
    path("M-59-22L-55-31-49-29-52-23ZM-47-34L-44-42Q-36-39-27-38L-26-31Q-37-30-47-34ZM-19-40Q-9-35 1-40L3-33Q-8-30-16-34ZM23-32L30-33 34-26 27-26Z", c.shine),
    oval(-4, -44, 4.4, 2.5, "#f1ab7588"), oval(7, -39, 2, 2, c.shine),
    ribbon(p));
}

function jadeBangs(c, p) {
  return group(at(0, 0, p.follow),
    path("M-76 0C-72-39-42-70-9-59Q0-56 7-59Q56-69 70-19Q77-7 85-15Q83-1 73 0Q78 8 84 4C79 20 46 14 28-3L34 7Q16 1 0-34Q-15 0-32 9L-28-4Q-46 13-65 17L-62 8Q-71 17-83 9Q-76 7-76 0Z", hair, 2.2),
    path("M-66 2Q-44-8-40-24Q-47-3-57 6L-46 4-61 12L-61 6ZM24-25Q43 2 70 2Q58 6 48 3L59 8Q35 5 24-25Z", "#11182b77"),
    line("M-9-49Q-19-51-31-39M-3-46Q-19-32-18-24M7-50Q20-52 37-40M22-37Q39-13 51-12M-48-34Q-57-14-69-8", 1.4, c.strand),
    path("M-61-26L-55-34-50-31-54-25ZM-46-33L-38-41-26-39-31-31ZM27-39Q41-36 49-29L45-23Q35-27 30-32ZM51-27L56-24 52-20Z", c.shine),
    oval(-27, -34, 2, 1.9, "#b2dece"), oval(38, -35, 3, 1.6, "#b2dece"));
}

export function backHair(species, p) {
  return (species === "monkey" ? ponytail(p) : species === "dragon" ? both(s => locks(s, p)) : "") +
    path("M-72 7C-77-29-45-66 1-61C45-66 75-32 72 5Q77 31 83 25Q82 44 69 47Q71 55 77 55Q62 67 43 56L-41 58Q-57 68-76 53Q-68 50-67 44Q-81 43-82 30Q-74 34-72 7Z", hair, 2.5);
}

export function head(species, c, p) {
  const cat = species === "cat", dragon = species === "dragon";
  const ears = both(s => {
    const flick = p.flick * (s === 1 ? 1 : -0.4);
    if (cat) return catEar(s, flick);
    if (dragon) return dragonEar(s, flick);
    return monkeyEar(s, flick);
  });
  const turned = Math.abs(p.turn);
  // 经过侧脸时，靠近镜头的一侧头发自然遮住远侧眉眼。
  const sweep = Math.max(0, (turned - 0.63) / 0.37);
  const profile = sweep > 0 && !p.back ? group(mirror(Math.sign(p.turn)),
    group("translate(-58 0) scale(" + sweep + " 1)",
      path("M-2-28C25-57 64-45 86-17Q69-2 75 18Q67 39 53 41L57 32Q39 56 2 48Q-21 39-2-28Z", hair, 1.8),
      path("M10-15Q44-33 66-24L60-17Q37-24 13-7Z", c.shine),
      line("M54-4Q54 24 37 35M6 31Q25 46 36 31", 1.3, c.strand))) : "";
  if (p.back) return ears + path("M-65-9Q0-93 66-15Q83 30 52 53Q4 71-49 53Q-80 37-65-9Z", hair, 2) +
    path("M-44-17Q-4-36 50-20L46-12Q8-22-42-8Z", c.shine) +
    (dragon ? both(antler) : cat ? "" : ponytail(p) + ribbon(p));
  return ears + (dragon ? both(s => sideBraid(s, p)) : "") +
    group(at(p.turn * 10, 0) + " scale(" + (1 - turned * 0.12) + " 1)",
      path("M-61-2Q-69 33-45 46Q-27 57 0 57Q28 57 47 45Q68 34 60-4Q46-48 0-45Q-50-40-61-2Z", url("skin"), 2.1),
      expression(species, p)) +
    both(s => group(mirror(s), group(at(0, 0, 1.8 * p.follow * s),
      path("M55-14Q50 14 61 24Q68 32 53 42L61 43Q57 50 47 53C66 58 72 48 74 35Q82 43 85 34Q72 35 73-3Z", hair, 1.9),
      path("M61 3Q74 25 65 33Q70 20 60 15Z", c.shine),
      line("M70 27Q73 42 62 47", 1.2, c.strand)))) +
    profile + group(at(9 * p.turn, 0), cat ? orangeBangs(c, p) : dragon ? jadeBangs(c, p) : cocoaBangs(c, p)) +
    (dragon ? both(antler) : "");
}
