// 原画每页从左上按阅读顺序编号，姿态切换发生在抬臂、腾空或触地时。
// 独立关节旋转弧度和离地高度用于离线合成，两条媒体在同一时间轴取样。
export function guardianFrame(clip, phase) {
  const t = phase % 1;
  const turn = 2 * Math.PI * t;
  const swing = Math.sin(turn);
  const breath = 0.5 - 0.5 * Math.cos(turn);
  const beat = beats => Math.sin(turn * beats);
  function jump(start, end, height) {
    if (t <= start || t >= end) return 0;
    const elapsed = (t - start) / (end - start);
    return height * 4 * elapsed * (1 - elapsed);
  }
  const wave = (pose, angle = 0, arm = 0, lift = 0, mirror = false) =>
    ({ pose, angle, arm, lift, mirror, breath });
  const gesture = (pose, angle, arm = 0) => {
    if (t < 0.08 || t > 0.93) return wave(0, -0.024 * swing);
    if (t < 0.14 || t > 0.87) return wave(8, 0.025);
    return wave(pose, angle, arm);
  };
  switch (clip) {
    case "idle": return wave(t > 0.67 && t < 0.715 ? 8 : 0, swing * 0.014);
    case "thinking": return wave(2, 0.021 * swing + 0.02 * breath);
    case "working": return wave(4, 0.018 * beat(2), 0.04 * beat(8));
    case "waiting": return wave(19, 0.035 * swing);
    case "celebrating":
    case "jump": {
      const up = jump(0.2, 0.72, clip === "jump" ? 58 : 45);
      if (up > 0) return wave(3, 0.062 * beat(2), 0, up);
      return wave(t > 0.11 && t < 0.81 ? 8 : 0, 0.04 * swing);
    }
    case "error": return wave(6, 0.027 * beat(4) * Math.pow(breath, 2));
    case "sleeping": return wave(5, 0.018 * swing);
    case "wave": return gesture(1, 0.021 * swing, 0.245 * beat(3));
    case "click-response": return gesture(13, 0.018 * beat(2));
    case "nose-boop": return gesture(13, 0.044 * swing, 0.08 * beat(2));
    case "stretch": return gesture(9, 0.04 * swing, 0.09 * swing);
    case "knead": return gesture(16, 0.015 * beat(3), 0.12 * beat(3));
    case "rub-face": return gesture(15, 0.036 * beat(2), 0.08 * beat(4));
    case "scratch-ear": return gesture(14, 0.029 * swing, 0.14 * beat(4));
    case "head-tilt": return gesture(19, -0.082 * breath);
    case "look-around": return gesture(18, 0.047 * swing);
    case "clap": return gesture(12, 0.026 * beat(3), 0.1 * (1 - Math.cos(turn * 3)));
    case "dance":
      if (t < 0.08 || t > 0.92 || Math.abs(t - 0.5) < 0.07) return wave(0, 0.024 * swing);
      return wave(10, 0.07 * beat(2), 0.18 * beat(2), jump(0.08, 0.43, 13) + jump(0.57, 0.92, 13), t > 0.5);
    case "spin": {
      const pose = t < 0.09 || t > 0.91 ? 0 : t < 0.25 || t > 0.75 ? 10 : 17;
      return wave(pose, 0.06 * swing, 0, jump(0.14, 0.86, 18), t > 0.5 && pose !== 0);
    }
    case "yawn": return gesture(15, 0.038 * swing, 0.06 * swing);
    case "bow": return gesture(11, 0.014 * swing);
    case "finger-heart": return gesture(7, 0.026 * swing);
    default: throw new Error("没有为片段定义原画 " + clip);
  }
}
