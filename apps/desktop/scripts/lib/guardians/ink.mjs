// 所有绘制都在离线构建中执行。以 320 像素画布为单位，先画底色，再画局部的明暗和线稿。
export const palettes = {
  cat: {
    ink: "#57291f", seam: "#a44a2d", hair: ["#ffce84", "#ffa34e", "#ed6d36", "#ae4326"],
    shine: "#ffe5ad", strand: "#b34a27", eye: ["#682019", "#e7771b", "#ffed81"],
    coat: ["#fff8e8", "#ffebcf", "#edb491"], trim: "#ff7937", shade: "#c94523",
  },
  monkey: {
    ink: "#3a1b22", seam: "#872e24", hair: ["#914a3a", "#64312d", "#462129", "#331826"],
    shine: "#cd8161", strand: "#401725", eye: ["#5d1720", "#cd3931", "#ffb174"],
    coat: ["#ff7350", "#e33422", "#961831"], trim: "#ffdd91", shade: "#6f221f",
  },
  dragon: {
    ink: "#1c243e", seam: "#246059", hair: ["#4b6383", "#2a3b59", "#1b2942", "#1b1b34"],
    shine: "#8bb0c5", strand: "#1a2540", eye: ["#163736", "#549858", "#f1fa81"],
    coat: ["#d4f3ce", "#97d2b9", "#519d96"], trim: "#ffda87", shade: "#16757c",
  },
};

export const white = "#fff8e6", gold = "#ffcf66", skin = "#ffdfc7", ruby = "#f04427";
export const ink = "currentColor";
export const url = name => "url(#" + name + ")";
export const hair = url("hair"), coat = url("coat"), brass = url("brass");
const pen = (w, color) => w ? ' stroke="' + color + '" stroke-width="' + w + '"' : "";
export const path = (d, fill, w = 0, color = ink) =>
  '<path d="' + d + '" fill="' + fill + '"' + pen(w, color) + '/>';
export const line = (d, w = 1.5, color) => path(d, "none", w, color);
export const oval = (x, y, rx, ry, fill, w = 0, color = ink) =>
  '<ellipse cx="' + x + '" cy="' + y + '" rx="' + rx + '" ry="' + ry + '" fill="' + fill + '"' + pen(w, color) + '/>';
export const group = (transform, ...pieces) =>
  '<g transform="' + transform + '">' + pieces.join("") + '</g>';
export const at = (x, y, rotation = 0) => "translate(" + x + " " + y + ") rotate(" + rotation + ")";
export const mirror = side => "scale(" + side + " 1)";
export const both = draw => draw(-1) + draw(1);

export function paint(c) {
  const shades = {
    hair: c.hair, coat: c.coat, iris: c.eye,
    brass: ["#fffdb3", "#ffcc55", "#d88120", "#faad3a"],
    skin: ["#ee946c", "#ffdbbd", "#ffecd8", "#ffe4cb"],
    sea: ["#283b5b", "#344f6d", "#206678", "#49b2a2", "#adf8cc"],
    boot: ["#844934", "#643032", "#3f2231"],
    silk: ["#ff9e56", "#fb4629", "#ce2020", "#8f1125"],
    plum: ["#6d4039", "#422635", "#291e30"],
  };
  return "<defs>" + Object.entries(shades).map(([name, colors]) =>
    '<linearGradient id="' + name + '" x1="0" y1="0" x2="0" y2="1">' +
    colors.map((color, i) => '<stop offset="' + i / (colors.length - 1) + '" stop-color="' + color + '"/>').join("") +
    "</linearGradient>").join("") +
    '<radialGradient id="rouge"><stop stop-color="#ff746c" stop-opacity=".68"/>' +
    '<stop offset="1" stop-color="#ff9386" stop-opacity="0"/></radialGradient></defs>';
}

export function sparkle(x, y, size, fill = gold, border = "#a34a28") {
  return group(at(x, y) + " scale(" + size / 10 + ")",
    path("M0-12Q2-3 10 0Q2 2 0 12Q-2 2-10 0Q-2-3 0-12Z", fill, 1.4, border),
    path("M0-8Q1-3 4-1L-3 1Z", "#fffce4"));
}

export function heart(x, y, size, angle = 0) {
  return group(at(x, y, angle) + " scale(" + size / 12 + ")",
    path("M0-6C-8-17-19-5-9 4L0 12 9 4C19-5 8-17 0-6Z", "#ff6472", 1.9, "#9f2d43"),
    line("M-8-3Q-7-7-4-6", 2.4, white));
}

export function bell(angle) {
  return group(at(0, 0, angle),
    oval(0, 1, 8.7, 8.3, brass, 1.7, "#612421"),
    path("M-8 2Q0-1 8 2L9 4Q0 2-9 4Z", gold, 1, "#79321c"),
    oval(0, 3.5, 2.4, 2.2, "#6e3019"),
    line("M0 5V9", 1.5, "#743721"), oval(-3, -3, 3.2, 1.5, "#ffffd7"));
}

export function cloud(x, y, size = 1) {
  return group(at(x, y) + " scale(" + size + ")",
    path("M-8 4C-17 3-13-6-6-4C-3-12 6-10 7-4C15-5 16 4 9 5Q0 7-8 4Z", brass, 1.3, "#804124"),
    line("M-8 1C-3 4-4-5 2-3C7-1 1 4 0 0M6-1Q9-2 10 1", 1.1, "#b56026"));
}
