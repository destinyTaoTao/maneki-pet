// 只在生成素材时运行。缩放、混色和编码由 build-friends.mjs 负责。
import { at, both, group, oval, paint, palettes } from "./guardians/ink.mjs";
import { pose } from "./guardians/motion.mjs";
import { backHair, head } from "./guardians/hair.mjs";
import { costume, step, tail } from "./guardians/costume.mjs";
import { sleeve } from "./guardians/sleeves.mjs";
import { letter, signals } from "./guardians/signals.mjs";

export function renderFriend(species, clip, t) {
  if (!Object.hasOwn(palettes, species) || !Number.isFinite(t) || t < 0 || t > 1) throw new Error("无效的角色或时间");
  const c = palettes[species], p = pose(species, clip, t);
  const turn = Math.abs(p.turn);
  const shoulders = 163 + p.crouch;
  const headPivot = at(p.look * 4 + p.turn * 5, -54 + 9 * p.down + 1.8 * p.breath, p.tilt);
  const costumePivot = "scale(" + (1 - 0.26 * turn) + " 1)";
  const arms = both(side => sleeve(species, c, side, p));
  const tailArt = tail(species, p);
  // 起跳时略向纵深收身，为耳尖和发带保留编码边距。
  const foreshorten = 1 - 0.0044 * p.lift;
  const chest = group(at(p.lean * 0.52, 0, 0.27 * p.lean),
    group(headPivot, backHair(species, p)),
    p.back ? "" : tailArt,
    group(costumePivot, p.back ? arms : "", costume(species, c, p), letter(p)),
    group(headPivot, head(species, c, p)),
    p.back ? tailArt : group(costumePivot, arms));
  return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 320" width="320" height="320" color="' +
    c.ink + '" stroke-linecap="round" stroke-linejoin="round">' + paint(c) +
    oval(160, 306, 43 - p.lift, 5, "#52324332") +
    group(at(160 + p.lean * 0.48, shoulders - p.lift),
      both(side => step(species, side, p)),
      group("scale(" + foreshorten + ")", chest)) +
    signals(p) + "</svg>";
}
