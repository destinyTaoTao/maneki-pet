const tau = Math.PI * 2;
const { abs, sin, cos, max, min } = Math;
const smooth = t => t <= 0 ? 0 : t >= 1 ? 1 : t * t * (3 - 2 * t);
const ease = (t, start, duration) => smooth((t - start) / duration);
const interval = (t, start, end, ramp) => ease(t, start, ramp) * (1 - ease(t, end - ramp, ramp));

// 所有点播动作从待机的支撑姿势出发，结束时回到原位。t=1 不再编码为重复帧。
export function pose(species, clip, t) {
  const cat = species === "cat", monkey = species === "monkey";
  const planted = ["sleeping", "thinking", "waiting", "error", "working"].includes(clip);
  const a = tau * t, breath = sin(a), wave = sin(2 * a), beat = sin(3 * a);
  const pulse = (1 - cos(a)) / 2;
  const hold = interval(t, 0.02, 0.97, 0.25);
  const is = (...names) => names.includes(clip);
  const asleep = is("sleeping");
  const cheerful = is("celebrating", "dance", "clap") || (is("wave", "click-response", "jump", "finger-heart", "nose-boop") && hold > 0.35);
  const excited = is("working", "knead", "dance", "wave", "celebrating");
  const baseTilt = cat ? -5 : monkey ? -5 : -0.6;
  const offset = cat ? 0.54 : monkey ? 0.23 : 0.72;
  const blink = interval(t, offset - 0.036, offset + 0.038, 0.027);
  const blinkAgain = monkey && is("idle") ? interval(t, 0.32, 0.386, 0.025) : 0;
  const blinkAmount = max(blink, blinkAgain);
  const earTwitch = interval(t, 0.63, 0.88, 0.1) * sin(5 * a);
  const lag = sin(a - 0.55) + sin(0.55);
  const follow = lag * 0.36 + (excited ? sin(a * 2 - 0.4) * hold * 0.72 : 0);
  let lean = 0, tilt = 0, down = 0, stride = 0, lift = 0, crouch = 0, look = 0;
  switch (clip) {
    case "idle":
      tilt = (cat ? 1.4 : monkey ? 2.1 : 0.9) * breath;
      look = (cat ? -0.36 : monkey ? 0.27 : 0.46) * interval(t, 0.32, 0.82, 0.12);
      break;
    case "waiting":
      tilt = -7 + 2 * breath; look = -0.35 + 0.2 * wave;
      break;
    case "thinking":
      tilt = 7 + 2 * breath; look = 0.77 - pulse * 0.31; down = -0.52;
      break;
    case "working":
      down = 0.68 + 0.18 * wave; look = 0.36 * breath; tilt = 2 * beat;
      break;
    case "error":
      down = 0.54 + pulse * 0.24; tilt = -3 + 2 * breath; lean = 1.8 * beat * pulse;
      break;
    case "sleeping":
      down = 0.96; tilt = 8 + breath; crouch = 3 + 3 * pulse; lean = -4;
      break;
    case "celebrating": case "jump": {
      // 起跳先屈膝，腾空段沿抛物线，着地后短暂吸收冲量。
      const flight = max(0, 1 - ((t - 0.48) / 0.25) ** 2);
      lift = flight * (is("jump") ? 18 : 12);
      crouch = 8 * interval(t, 0.02, 0.24, 0.11) + 6 * interval(t, 0.73, 0.95, 0.11);
      stride = flight * 0.74; tilt = -3 * flight;
      break;
    }
    case "dance":
      lean = 13 * breath; tilt = breath * 6; stride = wave;
      crouch = 4.8 * wave ** 2;
      break;
    case "spin":
      lean = 7 * breath; stride = 0.65 * wave; tilt = -3 * breath;
      break;
    case "bow":
      down = 2.05 * hold; crouch = pulse * 6;
      break;
    case "nose-boop":
      tilt = -5 * hold; down = 0.62 * pulse;
      break;
    case "click-response": case "rub-face":
      tilt = wave * 6 * hold; lean = 6 * wave * hold;
      break;
    case "scratch-ear":
      tilt = 10 * hold; down = 0.36 * pulse;
      break;
    case "head-tilt":
      tilt = 13 * hold - 4 * wave; look = -0.35 * hold;
      break;
    case "look-around":
      look = interval(t, 0, 0.52, 0.14) - interval(t, 0.45, 1, 0.14);
      tilt = look * 3; lean = look * 5;
      break;
    case "wave":
      tilt = 7 * hold; lean = -4 * pulse;
      break;
    case "stretch": case "yawn":
      down = -0.52 * hold; tilt = 3 * pulse; lift = 3 * pulse;
      break;
    case "clap": case "knead": case "finger-heart":
      tilt = 3 * beat * hold; down = (is("knead") ? 0.74 : 0.28) * hold;
      break;
    default: throw new Error("未知角色动作 " + clip);
  }
  const turn = is("spin") ? tau * smooth(t) : 0;
  const open = is("yawn") ? pulse : asleep || is("working", "thinking", "error") ? 0 :
    cheerful ? 0.64 + 0.18 * breath : monkey ? 0.76 + 0.09 * breath : 0;
  return {
    clip, a, wave, beat, pulse, hold, breath, lift, crouch, lean, stride, look, follow, down,
    stance: monkey && !planted ? (0.77 + 0.15 * breath) * (is("idle", "wave", "finger-heart") ? 1 : 1 - hold) : 0,
    tilt: baseTilt + tilt, turn: sin(turn), back: cos(turn) < 0,
    flick: 0.24 * breath + (asleep ? 0 : 0.6 * blinkAmount + 0.8 * earTwitch),
    tail: 0.65 * breath + 0.32 * wave, asleep, cheer: cheerful, worried: is("error"),
    blink: blinkAmount, open, wink: is("nose-boop", "finger-heart", "click-response") ? 1 : 0,
    winkAmount: hold, closed: asleep || (is("stretch", "yawn", "rub-face", "bow", "clap", "celebrating") && hold > 0.46),
  };
}

// 手腕目标在肩部局部坐标中插值。双手分左右驱动，袖口和手指由腕部朝向控制。
export function wrist(side, p) {
  const { clip, beat, wave, pulse, hold, breath } = p;
  const right = side === 1;
  let x = 57 + 1.6 * breath - (right ? 0 : 4 * p.stance), y = 60 + 1.8 * breath - (right ? 0 : 16 * p.stance);
  let palm = "rest";
  function reach(u, v, weight = hold, hand = "rest") {
    x += (u - x) * weight;
    y += (v - y) * weight;
    if (weight > 0.46) palm = hand;
  }
  switch (clip) {
    case "wave":
      if (right) reach(81 + 10 * beat, -22 + 5 * wave, hold, "wave");
      break;
    case "waiting":
      if (right) reach(69 + 4 * wave, -10 + breath * 5, 0.96, "wave");
      else reach(21, 31, 0.9);
      break;
    case "thinking":
      if (!right) reach(16, 4 + breath * 2, 1);
      else reach(16, 40, 1);
      break;
    case "working": case "knead":
      reach(18, 39 + 7 * side * beat, clip === "working" ? 1 : hold);
      break;
    case "rub-face":
      reach(45 + side * 5 * wave, -20 + 6 * side * beat);
      break;
    case "scratch-ear":
      if (right) reach(76, -27 + 7 * beat);
      break;
    case "jump": case "celebrating":
      reach(72, 14 - 23 * pulse, hold, "wave");
      break;
    case "stretch":
      reach(78, -16 - 6 * pulse);
      break;
    case "click-response": case "nose-boop":
      if (!right) reach(28, -2, hold, "wave");
      break;
    case "clap":
      reach(7 + 9 * (1 + Math.cos(4 * p.a)), 30);
      break;
    case "finger-heart":
      if (right) reach(43, 5, hold, "heart");
      else reach(23, 37);
      break;
    case "dance":
      reach(68, 23 + 25 * side * wave, hold, "wave");
      break;
    case "yawn":
      if (!right) reach(9, -11);
      break;
    case "bow":
      reach(14, 45);
      break;
    case "sleeping": case "error":
      reach(11, 34 + breath * 2, 1);
      break;
    case "spin":
      reach(69, 36);
      break;
  }
  return { x, y, palm };
}
