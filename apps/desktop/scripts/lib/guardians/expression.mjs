import { at, both, group, line, mirror, oval, path, sparkle, url, white } from "./ink.mjs";

// 每只眼睛在自己的局部坐标中绘制。上下眼睑沿弧线合拢，瞳孔在眼白范围内转动。
function eye(species, side, p) {
  const sleepy = species === "cat";
  const blink = p.wink === side ? Math.max(p.winkAmount, p.blink) : p.blink;
  const height = (sleepy ? 0.79 : species === "dragon" ? 0.96 : 1.03) * (1 - blink);
  const lash = "#311821";
  const frame = "lid" + (side < 0 ? "L" : "R");
  const x = p.look * side * 4.2;
  const y = p.down * 3;
  const lid = sleepy
    ? "M-16-6Q-7-12 4-12Q13-13 17-9C19 5 13 14 0 14C-13 14-17 4-16-6Z"
    : "M-16-4C-11-21 14-20 17-7C20 5 12 15 0 15C-11 15-17 8-16-4Z";
  const brow = p.worried ? "M-11-24Q-3-17 9-19" : p.cheer ? "M-10-22Q0-29 8-24" : "M-10-22Q-1-26 9-22";
  const fold = p.cheer ? "M-14 2Q0-14 15 0L20-3M12-2L17-6" : "M-14 2Q-1 10 15 1L20-2M13 2L19 3";
  const sight = p.turn * side;
  return group(at(side * 32, 19 + (sleepy ? 1 : 0), side * (sleepy ? -4 : 3)) + " scale(" +
      side * (1 - Math.max(0, sight) * 0.45) + " 1)",
    line(brow, 1.8, "#844035"),
    height < 0.11 || p.closed ? line(fold, 3.8, lash) :
    group("scale(1 " + height + ")",
      '<clipPath id="' + frame + '">' + path(lid, white) + "</clipPath>",
      path(lid, "#fffdf8", 1.5, "#b36b50"),
      '<g clip-path="url(#' + frame + ')">',
      group(at(x, y),
        oval(-1, 0, 13.7, 16.2, url("iris"), 1.5, lash),
        path("M-13 5Q-4 13 11 4Q5 16-3 15Q-11 13-13 5Z", "#fff28b77"),
        oval(-1, -2, 5.7, 8.2, "#311424d1"),
        path("M-4 12Q-3 6 3 7L6 12Q0 15-4 12Z", "#fff8afce"),
        line("M-10 5L-9 8M8 4L7 7", 1.2, "#fffbc5")),
      path("M-18-18H20L18 0Q0-8-19-1Z", "#35162453"),
      oval(-5 * side + x, -7 + y, 4.6, 4.2, "#fffefd"),
      oval(-9 * side + x, -1 + y, 1.6, 1.6, "#fffefd"),
      oval(7 * side + x, 6 + y, 2.1, 1.9, "#ffffee"),
      "</g>",
      path(sleepy
        ? "M-17-4Q-15-16 8-15Q15-14 22-19L18-12 24-13 18-6 14 1C15-11-7-14-17-4Z"
        : "M-17-2C-15-15-3-19 7-17Q14-16 18-20L17-15 24-17 19-11 24-12 17-5 15 2C17-16-8-18-17-2Z",
      lash, 1, lash),
      line("M9 12Q14 10 16 6", 1.3, "#883e32")),
    oval(9, 16.5, 19, 9.4, url("rouge")),
    line("M3 15L1 19M8 15L6 19M13 15L11 18", 1.15, "#ed8576"));
}

function smile(species, p) {
  const lip = "#772c30";
  if (p.worried) return line("M-5 2Q0-3 5 2", 1.9, lip);
  if (p.asleep) return oval(0, 1, 2.7, 2.1, "#bf6050", 1.5, lip);
  if (p.open > 0.12) return group("scale(" + (0.6 + p.open * 0.4) + " " + p.open + ")",
    path("M-10-2Q0 1 10-2Q9 12 0 12Q-9 12-10-2Z", "#a63138", 1.6, lip),
    path("M-7 5Q0-1 7 5Q5 11 0 11Q-5 11-7 5", "#ff9686"),
    species === "cat" ? path("M4 0H8L6 3Z", white) : "");
  if (species === "cat") return line("M-8 0Q-5 4 0-1Q4 4 8 0", 1.9, lip);
  return line("M-5 0Q0 4 5-0.5", 1.9, lip);
}

export function expression(species, p) {
  const yaw = Math.abs(p.turn);
  const lift = species === "monkey" ? -1 : 0;
  return group(at(29 * p.turn + 2 * p.look, p.down * 3.7 + lift) + " scale(" + (1 - yaw * 0.3) + " 1)",
    species === "dragon" ? sparkle(0, -11, 8, "#ffdb8f") : "",
    both(side => side * p.turn < 0.89 ? eye(species, side, p) : ""),
    group(at(6 * p.turn, p.open > 0.12 ? 34 : 39), smile(species, p)));
}
