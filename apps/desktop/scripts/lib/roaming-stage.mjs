// 两组八帧步态。每两步一循环，手动点播走四步或跑六步。每个姿势使用独立分镜。
export const frames = {
  walk: { sheet: "walk", frameCount: 16, framesPerSecond: 10 },
  run: { sheet: "run", frameCount: 24, framesPerSecond: 15 },
  skip: { sheet: "extra", frameCount: 24, framesPerSecond: 15 },
  scout: { sheet: "extra", frameCount: 22, framesPerSecond: 10 },
};

// 画面中心投影在原画的横坐标，按肩、胯和支撑脚校准。尾巴和发饰不参与重心计算。
export const register = {
  starlight: {
    walk: [204, 586, 971, 1355, 202, 586, 972, 1357],
    run: [175, 556, 937, 1320, 170, 557, 938, 1322],
    extra: [245, 669, 1111, 1540, 226, 672, 1087, 1548],
  },
  monkey: {
    walk: [224, 668, 1110, 1554, 224, 669, 1110, 1552],
    run: [223, 663, 1106, 1546, 219, 665, 1106, 1548],
    extra: [242, 665, 1100, 1524, 229, 655, 1084, 1522],
  },
  dragon: {
    walk: [226, 669, 1114, 1556, 226, 670, 1114, 1558],
    run: [235, 675, 1119, 1561, 233, 675, 1119, 1565],
    extra: [232, 658, 1100, 1533, 227, 670, 1076, 1551],
  },
};

// 由 Playwright 在离线页面中运行。只用原画、脚底配准和短暂的星点效果。
export async function render({ id, species, art, registration, frameCount, framesPerSecond }) {
  function canvas(w, h) {
    const element = document.createElement("canvas");
    element.width = w;
    element.height = h;
    const context = element.getContext("2d", { willReadFrequently: true });
    context.imageSmoothingQuality = "high";
    return context;
  }
  const image = new Image();
  image.src = art;
  await image.decode();
  const { width, height } = image;
  const source = canvas(width, height);
  source.drawImage(image, 0, 0);
  const rgba = source.getImageData(0, 0, width, height);
  // 清除透明区域的低 alpha 噪点，与桌宠轮廓阈值一致。
  for (let i = 3; i < rgba.data.length; i += 4) if (rgba.data[i] < 16) rgba.data[i] = 0;
  source.putImageData(rgba, 0, 0);
  const poses = registration.map((axis, i) => {
    const x = Math.round((i % 4) * width / 4), y = Math.round((i >> 2) * height / 2);
    const right = Math.round((i % 4 + 1) * width / 4), bottom = Math.round(((i >> 2) + 1) * height / 2);
    let l = right, r = x, top = bottom, sole = y;
    for (let b = y; b < bottom; b++) for (let a = x; a < right; a++) {
      if (rgba.data[4 * (b * width + a) + 3] < 48) continue;
      l = Math.min(l, a);
      r = Math.max(r, a);
      top = Math.min(top, b);
      sole = Math.max(sole, b);
    }
    if (l <= x || r >= right - 1 || top <= y || sole >= bottom - 1 || axis <= l || axis >= r) {
      throw new Error([species, id, i, "原画重叠、裁切或轴心错误"].join(" "));
    }
    return { axis, x, y, w: right - x, h: bottom - y, l, r, top, sole };
  });
  const video = canvas(384, 384), sheet = canvas(192 * frameCount, 192);
  const png = [];
  const stride = 30 / framesPerSecond;
  const accent = { starlight: "#8aabff", monkey: "#fc798a", dragon: "#3bc6a9" }[species];

  function draw(i, h, lift = 0) {
    const p = poses[i];
    const scale = h / (p.sole - p.top + 1);
    const foot = 353 - lift;
    if ((p.axis - p.l) * scale >= 190 || (p.r - p.axis) * scale >= 190 || foot - h < 2) {
      throw new Error([species, id, i, "姿势超出画布"].join(" "));
    }
    video.drawImage(source.canvas, p.x, p.y, p.w, p.h,
      192 + (p.x - p.axis) * scale, foot - (p.sole + 1 - p.y) * scale, p.w * scale, p.h * scale);
  }
  function glint(x, y, r, color) {
    if (r < .5) return;
    video.beginPath();
    video.moveTo(x, y - r);
    for (const [dx, dy] of [[1, -1], [1, 1], [-1, 1], [-1, -1]]) {
      const sx = dx * r, sy = dy * r;
      const horizontal = dx !== dy;
      video.quadraticCurveTo(x + sx * .12, y + sy * .12, x + (horizontal ? sx : 0), y + (horizontal ? 0 : sy));
    }
    video.fillStyle = color;
    video.fill();
  }
  function skip(frame) {
    // 两次单脚跳，第二跳更低。膝盖先蓄力，腾空时脚尖随屈膝收起，落地再屈膝缓冲。
    const high = frame < 23;
    const t = high ? frame : frame - 23;
    const flight = high ? 15 : 12;
    if (t < 2 || t > flight + 6) return draw(4, 313);
    if (t < 5 || t > flight + 4) return draw(0, 293);
    const p = (t - 5) / flight;
    const air = 4 * p * (1 - p);
    const lift = air * (high ? 34 : 23);
    const cel = p < .23 ? 1 : p < .78 ? 2 : 3;
    const h = cel === 2 ? 270 : 309;
    draw(cel, h, lift + (cel === 2 ? 39 : 0));
    for (const sign of [-1, 1]) {
      glint(192 + sign * (91 + 42 * p), 142 - 56 * air + sign * 13, air * 13, sign > 0 ? accent : "#ffbf46");
      glint(192 + sign * (116 + 30 * p), 172 - 78 * air, air * 7, "#ffd579");
    }
  }
  function scout(frame) {
    const cel = frame < 7 || frame >= 60 ? 4 : frame < 12 || frame >= 55 || (frame >= 31 && frame < 36) ? 5
      : frame < 31 ? 6 : 7;
    // 桃桃猴两张张望原画都朝左。第一眼跟随右边星光，回到正面再看左侧。
    video.save();
    if (species === "monkey" && cel === 6) video.setTransform(-1, 0, 0, 1, 384, 0);
    draw(cel, cel < 6 ? 313 : 318);
    video.restore();
    if (cel < 6) return;
    const t = (frame - (cel === 6 ? 12 : 36)) / 19;
    const blink = Math.sin(Math.PI * t);
    const side = cel === 6 ? 1 : -1;
    glint(192 + side * (123 + 12 * t), 121 - 18 * t, blink * 13, "#ffc853");
    glint(192 + side * (142 + 14 * t), 105 - 22 * t, blink * 8, accent);
  }
  for (let i = 0; i < frameCount * stride; i++) {
    video.clearRect(0, 0, 384, 384);
    const cel = Math.floor(i / stride) % 8;
    if (id === "walk") draw(cel, [310, 305, 313, 318][cel % 4]);
    if (id === "run") draw(cel, [277, 292, 300, 312][cel % 4], cel % 4 === 0 ? 42 : 0);
    if (id === "skip") skip(i);
    if (id === "scout") scout(i);
    png.push(video.canvas.toDataURL().split(",")[1]);
    if (i % stride === 0) sheet.drawImage(video.canvas, i / stride * 192, 0, 192, 192);
  }
  const webp = sheet.canvas.toDataURL("image/webp", .91);
  if (!webp.startsWith("data:image/webp;base64,")) throw new Error("无法编码 WebP");
  return { png, webp: webp.split(",")[1] };
}
