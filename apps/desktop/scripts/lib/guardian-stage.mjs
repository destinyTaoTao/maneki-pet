// 浏览器离线运行。坐标取自 1254×1254 的透明原画，按每格的脚底、脊柱和肩线对齐。
// 每行是可见矩形、支撑点横坐标、绘制高度。坐标均以完整原画左上角为原点。
export const poses = {
  monkey: [
    [160,5,330,613,301,626], [753,5,364,613,930,626], [163,637,341,608,279,624], [762,632,365,577,934,578],
    [158,31,360,516,318,510], [743,31,348,516,900,503], [160,616,350,627,309,626], [752,614,348,629,930,626],
    [166,8,318,606,303,626], [764,12,324,602,921,644], [116,634,410,608,283,617], [760,655,351,581,919,583],
    [166,9,319,608,308,626], [780,8,326,609,897,626], [159,635,333,608,305,626], [771,640,341,603,923,626],
    [160,7,332,603,306,624], [745,12,393,592,906,611], [138,641,358,598,286,626], [747,637,354,598,930,610],
  ],
  dragon: [
    [160,8,386,598,316,626], [756,8,412,598,960,626], [168,635,395,599,327,625], [699,628,491,557,937,580],
    [108,50,460,498,313,528], [702,57,452,485,921,515], [163,611,390,604,346,626], [744,615,411,600,927,626],
    [160,7,387,600,322,626], [747,6,380,593,925,644], [109,628,467,606,340,617], [761,668,384,555,928,586],
    [160,7,378,587,322,626], [739,17,405,580,884,626], [177,632,378,605,344,626], [727,643,390,593,901,626],
    [137,11,399,576,312,625], [717,11,440,577,955,611], [142,649,397,580,326,626], [767,640,390,586,939,610],
  ],
};

// 各手臂的转轴与活动区域，分离伸出的手掌、袖口和键盘上的指尖。
// 圆形关节在局部原画内运动。招手时手腕伸出轮廓，单独分层，不在背景留下残影。
export const joints = {
  monkey: {
    1: [[805,215,68]], 4: [[373,428,31]], 9: [[808,131,39], [1030,140,38]],
    10: [[172,775,44]], 12: [[282,303,34], [302,303,34]], 13: [[866,255,35]],
    14: [[206,855,34]], 15: [[993,863,32]], 16: [[266,318,38], [367,322,38]],
  },
  dragon: {
    1: [[826,203,65]], 4: [[275,390,24], [382,399,27]], 9: [[812,107,29], [1020,106,29]],
    10: [[225,775,39]], 12: [[298,269,28], [327,267,29]], 13: [[856,245,32]],
    14: [[242,823,37]], 15: [[987,863,32]], 16: [[286,279,35], [373,277,35]],
  },
};

export async function prepareStage({ sheets, atlas }) {
  const images = await Promise.all(sheets.map(async src => {
    const image = new Image();
    image.src = src;
    await image.decode();
    if (image.width !== 1254 || image.height !== 1254) throw new Error("原画规格已变，须重新校准关节");
    return image;
  }));
  const cuts = atlas.map(([x, y, w, h], index) => {
    const layer = document.createElement("canvas");
    layer.width = w + 8;
    layer.height = h + 8;
    const g = layer.getContext("2d");
    g.drawImage(images[Math.floor(index / 4)], 4 - x, 4 - y);
    return layer;
  });
  // 头像与星夜小招一样使用半身构图，保留发饰与金铃，衣柜里无需额外解码视频。
  const [x, , , , axis] = atlas[0];
  const portrait = document.createElement("canvas");
  portrait.width = portrait.height = 320;
  const g = portrait.getContext("2d");
  g.imageSmoothingQuality = "high";
  g.scale(0.81, 0.81);
  g.drawImage(cuts[0], 187 + x - axis, 6);
  window.guardianPoses = cuts;
  return portrait.toDataURL().split(",")[1];
}

// 768px 双倍采样。主视频和降级精灵共用同一画面，按 30 / 10 fps 分别输出。
export function renderClip({ frames, clip, atlas, rig, species }) {
  function canvas(width, height) {
    const el = document.createElement("canvas");
    el.width = width;
    el.height = height;
    const g = el.getContext("2d", { willReadFrequently: true });
    g.imageSmoothingQuality = "high";
    return g;
  }
  const g = canvas(768, 768);
  const video = canvas(384, 384);
  const strip = canvas(192 * frames.length / 3, 192);
  const dragon = species === "dragon";
  const tau = Math.PI * 2;
  const png = [];
  const gold = "#ffc851";
  const accent = dragon ? "#5cd6b4" : "#ff7e89";

  function drawPose({ pose, angle, arm, lift, mirror, breath }) {
    const [x, y, w, h, axis, height] = atlas[pose];
    const art = window.guardianPoses[pose];
    const zoom = height / h;
    const seam = y + h * (pose === 4 || pose === 5 ? 0.56 : 0.434);
    const center = x + w / 2;
    const wave = pose === 1;
    const limbs = rig[pose] || [];
    const draw = () => g.drawImage(art, x - 4, y - 4);
    function wristBoundary() {
      const contour = dragon
        ? [[774,151],[806,151],[814,166],[824,177],[831,164],[836,164],[833,181],[833,195],
          [835,199],[819,212],[809,207],[776,202]]
        : [[748,155],[794,155],[799,177],[803,185],[813,174],[821,173],[820,181],[814,191],
          [812,206],[817,211],[800,225],[789,220],[748,215]];
      g.moveTo(...contour[0]);
      for (const point of contour.slice(1)) g.lineTo(...point);
      g.closePath();
    }
    g.save();
    g.translate(384, 706 - lift);
    g.scale(mirror ? -zoom : zoom, zoom);
    g.translate(-axis, -y - h);
    // 支撑脚固定，起跳时沿抛物线离地。领口处保留绘制重叠，防止转头露出透明缝。
    g.save();
    g.beginPath();
    g.rect(x - 6, seam - 7, w + 12, h);
    g.clip();
    draw();
    g.restore();
    g.save();
    g.translate(center, seam - breath * (pose === 5 ? 4 : 2.5));
    g.rotate(angle);
    g.translate(-center, -seam);
    g.beginPath();
    g.rect(x - 7, y - 8, w + 14, seam - y + 17);
    g.clip();
    if (wave) {
      g.save();
      g.beginPath();
      g.rect(x - 7, y - 8, w + 14, h + 16);
      wristBoundary();
      g.clip("evenodd");
      draw();
      g.restore();
      const [wx, wy] = limbs[0];
      g.beginPath();
      g.ellipse(wx, wy, 13, 10, -0.8, 0, tau);
      g.fillStyle = "#fed9c3";
      g.fill();
      g.translate(wx, wy);
      g.rotate(arm);
      g.translate(-wx, -wy);
      g.beginPath();
      wristBoundary();
      g.clip();
    }
    draw();
    g.restore();
    if (!wave && arm) {
      for (const [index, [px, py, radius]] of limbs.entries()) {
        g.save();
        g.beginPath();
        g.arc(px, py - radius * 0.58, radius, 0, tau);
        g.clip();
        g.translate(px, py);
        g.rotate(index ? -arm : arm);
        g.translate(-px, -py);
        draw();
        g.restore();
      }
    }
    g.restore();
  }

  function glint(x, y, r, color, rotation = 0) {
    g.save();
    g.translate(x, y);
    g.rotate(rotation);
    g.beginPath();
    g.moveTo(0, -r);
    for (let j = 0; j < 4; j++) {
      g.quadraticCurveTo(r * 0.14, -r * 0.12, r * 0.8, 0);
      g.rotate(Math.PI / 2);
      g.lineTo(0, -r);
    }
    g.closePath();
    g.strokeStyle = "#fff9e7";
    g.lineWidth = 3;
    g.stroke();
    g.fillStyle = color;
    g.fill();
    g.restore();
  }

  function particles(t, frame) {
    const wave = Math.sin(Math.PI * t);
    const cycle = tau * t;
    const count = (...types) => types.includes(clip);
    g.save();
    if (count("sleeping", "thinking", "waiting")) {
      const baseY = clip === "sleeping" ? 235 : 150;
      const baseX = dragon ? 545 : 580;
      for (let j = 0; j < 3; j++) {
        const age = (t + j / 3) % 1;
        const a = Math.sin(Math.PI * age);
        g.globalAlpha = a * 0.9;
        g.beginPath();
        g.arc(baseX + 53 * age + 8 * Math.sin(age * tau), baseY - 105 * age, 5 + 11 * age, 0, tau);
        g.fillStyle = clip === "waiting" ? "#f6ae42" : dragon ? "#84d2c0" : "#ffac99";
        g.strokeStyle = "#fffced";
        g.lineWidth = 3;
        g.fill();
        g.stroke();
      }
    } else if (count("idle", "working")) {
      const [x, y] = clip === "working" ? dragon ? [370, 584] : [315, 561] : dragon ? [393, 361] : [396, 358];
      g.globalAlpha = wave * wave;
      glint(x - 8 + 16 * t, y, wave * 12, "#fff8bc", t);
    } else if (count("click-response", "finger-heart", "nose-boop")) {
      for (const side of [-1, 1]) {
        const u = side < 0 ? t : Math.max(0, (t - 0.15) / 0.85);
        const size = (side < 0 ? 17 : 22) * Math.sin(Math.PI * u);
        g.save();
        g.translate(384 + side * (167 + 34 * u), 303 - 200 * u);
        g.rotate(side * 0.16);
        g.scale(size, size);
        g.beginPath();
        g.moveTo(0, 1);
        g.bezierCurveTo(-2.3, -0.5, -0.64, -1.5, 0, -0.6);
        g.bezierCurveTo(0.64, -1.5, 2.3, -0.5, 0, 1);
        g.strokeStyle = "#fff2eb";
        g.lineWidth = 0.16;
        g.stroke();
        g.fillStyle = "#ff7084";
        g.fill();
        g.restore();
      }
    } else if (count("error")) {
      const p = (2 * t) % 1;
      g.globalAlpha = Math.sin(Math.PI * p);
      g.fillStyle = "#83c8f6";
      g.strokeStyle = "#f6fdff";
      g.lineWidth = 3;
      g.translate(540, 214 + 55 * p * p);
      g.beginPath();
      g.moveTo(0, -22);
      g.bezierCurveTo(-4, -14, -28, 11, 0, 14);
      g.bezierCurveTo(27, 11, 3, -15, 0, -22);
      g.stroke();
      g.fill();
    } else if (count("celebrating", "jump", "spin", "dance", "clap", "wave", "stretch", "bow")) {
      const n = count("celebrating", "dance", "spin") ? 8 : count("clap", "jump") ? 5 : 2;
      for (let i = 0; i < n; i++) {
        const side = i % 2 ? 1 : -1;
        const d = Math.sin(Math.PI * Math.min(1, Math.max(0, (t - (i % 3) * 0.1) * 1.4)));
        const sx = 384 + side * (172 + 23 * (i % 3) + 69 * t);
        const sy = 238 + Math.floor(i / 2) * 88 - 120 * d + 40 * t * t - frame.lift;
        g.globalAlpha = d;
        glint(sx, sy, d * (i % 3 ? 14 : 20), i % 2 ? gold : accent, cycle * side / 3);
      }
    }
    g.restore();
  }

  for (const [i, frame] of frames.entries()) {
    g.clearRect(0, 0, 768, 768);
    g.save();
    g.translate(384, 709);
    g.scale(1 - frame.lift / 145, 0.09);
    const shade = g.createRadialGradient(0, 0, 0, 0, 0, 155);
    shade.addColorStop(0, "#3a293c42");
    shade.addColorStop(1, "#37283800");
    g.fillStyle = shade;
    g.fillRect(-155, -155, 310, 310);
    g.restore();
    drawPose(frame);
    particles(i / frames.length, frame);
    video.clearRect(0, 0, 384, 384);
    video.drawImage(g.canvas, 0, 0, 384, 384);
    png.push(video.canvas.toDataURL().split(",")[1]);
    if (i % 3 === 0) strip.drawImage(g.canvas, i / 3 * 192, 0, 192, 192);
  }
  const webp = strip.canvas.toDataURL("image/webp", 0.94);
  if (!webp.startsWith("data:image/webp;base64,")) throw new Error("当前 Chromium 不支持 WebP 编码");
  return { png, webp: webp.split(",")[1] };
}
