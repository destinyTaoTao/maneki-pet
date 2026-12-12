import { at, both, gold, group, heart, line, oval, path, sparkle, white } from "./ink.mjs";

// 工作时的信纸盖在衣服前、袖子后。其余图形只在对应动作中出现。
export function letter(p) {
  if (p.clip !== "working") return "";
  return group(at(0, 44, 3 * p.wave),
    path("M-29-13L30-13L29 18H-29Z", "#fff7df", 2.3),
    path("M-29 17L0-3L28 17Z", "#ffcf85", 1.4),
    path("M-29-13H30L0 7Z", white, 1.8),
    oval(0, 5, 6, 6, "#e74832", 1.5), sparkle(0, 5, 3.7));
}

export function signals(p) {
  const { pulse, breath, wave, hold } = p;
  switch (p.clip) {
    case "waiting":
      return group(at(271, 84 + breath * 5, 9),
        path("M-9-13Q0-22 9-13L5 6Q0 10-5 6Z", gold, 2.4),
        oval(0, 16, 5, 5, gold, 2.2), oval(-3, -10, 1.7, 3.2, white));
    case "thinking":
      return group(at(51, 87 - breath * 6, -12), oval(15, 24, 3.7, 3.7, white, 1.8),
        oval(8, 15, 4.6, 4.2, white, 2),
        path("M-10 5C-29 5-28-15-16-15C-19-30 5-30 6-18C24-23 24 3 11 4Z", white, 2.3),
        line("M-10-13C-8-21 3-18 2-14Q2-11-3-10L-3-8", 3.2), oval(-3, -3, 1.5, 1.5, "#562d32"));
    case "sleeping":
      return group(at(268, 80 - pulse * 12, 9), line("M-20 12H-6L-20 26H-6M-9-12H9L-9 6H9", 6),
        line("M-20 12H-6L-20 26H-6M-9-12H9L-9 6H9", 3.5, "#a7d5ff"));
    case "error":
      return group(at(242, 79 + wave * 4, -15),
        path("M0-14C-30 25 30 25 0-14Z", "#65c6f5", 2.1), oval(-3, 4, 2.6, 4, white));
    case "dance":
      return group(at(48, 92 + wave * 7, -9), oval(-7, 5, 9, 7, "#fd6588", 2),
        path("M-1 6V-21L15-18L15-9L3-11V6Z", "#fe8aaa", 2)) + sparkle(270, 120 + 8 * breath, 9);
    case "finger-heart": case "click-response": case "nose-boop":
      return hold ? heart(244 - pulse * 6, 145 - pulse * 31, (p.clip === "finger-heart" ? 17 : 13) * hold, 12) : "";
    case "celebrating": case "jump": case "clap":
      return both(s => sparkle(160 + 111 * s, 104 + s * 38 - 8 * wave, 10 + s * 3 * wave) +
        sparkle(159 + 124 * s, 87 + s * 38 - 7 * wave, 5 + s * 2 * breath, "#fd966b"));
    default: return "";
  }
}
