// 内置角色的离线骨骼与造型。坐标为 320 × 320，传入一段动作的归一化时间。
// 只有生成好的视频和精灵图进入桌面端，动作包内不执行脚本。
const coats = {
  cat: { ink: "#683929", light: "#ffd281", fur: "#ffab4a", dark: "#e97b31", lining: "#ffaaa0", ribbon: "#e95740", edge: "#b6372b" },
  monkey: { ink: "#58322c", light: "#d49463", fur: "#b46b45", dark: "#8c4a34", lining: "#ffac83", ribbon: "#ffb635", edge: "#df7b28" },
  dragon: { ink: "#255053", light: "#b2eecc", fur: "#69cfb9", dark: "#38a5a2", lining: "#ffe089", ribbon: "#ff896b", edge: "#d8583f" },
};

const milk = "#fff5de", blush = "#ff9780", gold = "#ffcd59", eye = "#452931";
const none = "none", coat = "url(#coat)", ivory = "url(#cream)";
const path = (d, fill, w = 0, stroke = "currentColor") =>
  `<path d="${d}" fill="${fill}" stroke="${stroke}" stroke-width="${w}"/>`;
const line = (d, w = 4, stroke) => path(d, none, w, stroke);
const oval = (x, y, rx, ry, fill, w = 0, stroke = "currentColor") =>
  `<ellipse cx="${x}" cy="${y}" rx="${rx}" ry="${ry}" fill="${fill}" stroke="${stroke}" stroke-width="${w}"/>`;
const g = (transform, ...items) => `<g transform="${transform}">${items.join("")}</g>`;
const at = (x, y, r = 0) => `translate(${x} ${y}) rotate(${r})`;
const both = draw => [-1, 1].map(draw).join("");
const sin = Math.sin, cos = Math.cos;
const spark = (x, y, r, color = gold) => g(at(x,y) + ` scale(${r / 12})`,
  path("M0 -13 Q2 -2 11 0 Q2 2 0 13 Q-2 2 -11 0 Q-2 -2 0 -13Z",color,2.5));
const heart = (x, y, s) => g(at(x,y,-9) + ` scale(${s})`,
  path("M0 12 C-31 -4 -10 -23 0 -10 C10 -23 31 -4 0 12Z","#ff7978",3.4),
  line("M-11 -5 Q-11 -8 -8 -8",2.3,"#fff4ec"));

function colors(c) {
  return `<defs>
    <linearGradient id="coat" x2="0" y2="1">
      <stop stop-color="${c.light}"/><stop offset=".6" stop-color="${c.fur}"/><stop offset="1" stop-color="${c.dark}"/>
    </linearGradient>
    <linearGradient id="cream" x2="0" y2="1">
      <stop stop-color="#fffaf0"/><stop offset=".78" stop-color="${milk}"/><stop offset="1" stop-color="#ffdfb8"/>
    </linearGradient>
  </defs>`;
}

function tail(species, c, swing) {
  const x = 264 + 7 * swing;
  if (species === "monkey") {
    const d = "M196 267 C247 296 288 265 274 232 C263 207 228 220 239 239 Q244 248 253 240";
    return g(at(196,267,-swing*8)+" translate(-196 -267)",line(d,22), line(d,13,c.fur),line("M272 239 Q269 222 255 224",3.5,c.light));
  }
  if (species === "dragon") {
    return g(at(195,267,-swing*8)+" translate(-195 -267)",
      path("M224 249 Q238 220 250 242 Q269 209 275 239 L225 269Z",gold,4.5),
      path("M183 281 Q267 302 285 227 Q288 210 275 220 Q251 257 209 235Z",coat,5),
      path("M215 282 Q255 281 273 246 Q247 268 212 261Z",milk),
      oval(252,254,4,4,c.dark));
  }
  const d = `M197 264 C270 294 ${x+30} 234 ${x} 215`;
  return line(d,36)+line(d,26,c.fur)+
    line(`M${x+7} 221 Q${x+15} 228 ${x+13} 238`,26,"#ef8132")+
    line(`M${x+6} 220 L${x} 215`,26,milk);
}

function ears(species, c, flick) {
  return both(side => g(`scale(${side} 1) translate(78 -42) rotate(${flick * side})`,
    species === "cat" ?
      path("M-50 -22 C-30 -44 4 -74 17 -64 C31 -54 27 -4 19 21Z",coat,5)+
      path("M-25 -25 Q-5 -46 9 -49 Q14 -40 10 -8Z",c.lining)+
      line("M-14 -23 Q-5 -34 1 -33",4,"#ffdfc4")
    : species === "monkey" ?
      oval(13,24,39,40,coat,5)+oval(16,25,26,26,"#ffc098",3.5)+
      line("M18 40 Q37 26 24 14 Q15 8 10 17",5,"#df8163")
    : path("M1 38 C32 34 54 9 53 -16 Q51 -23 39 -16 Q15 -6 -2 -14Z",coat,5)+
      path("M13 21 Q34 17 38 -4 Q27 2 8 1Z",c.lining)+
      path("M-45 -12 C-58 -70 -36 -78 -31 -61 L-27 -50 Q-8 -68 -8 -49 Q-9 -36 -22 -28 L-18 -10Z",gold,5)+
      line("M-39 -55 L-38 -45",4,milk)));
}

function headShape(species,c,back) {
  const outline = species === "cat" ?
    "M-99 -12 C-96 -53 -49 -72 0 -72 C52 -72 96 -49 99 -12 Q109 7 106 21 L100 18 Q103 28 107 32 Q86 72 0 70 Q-89 72 -107 32 Q-101 28 -100 18 L-106 21 Q-109 7 -99 -12Z"
  : species === "monkey" ?
    "M-94 6 C-95 -46 -52 -72 -20 -70 Q-32 -86 -12 -81 Q8 -89 22 -70 C70 -64 98 -30 95 9 Q93 70 0 70 Q-95 70 -94 6Z"
  : "M-101 9 C-100 -34 -69 -66 -22 -69 Q-4 -82 13 -71 C66 -70 103 -35 102 10 Q112 74 0 70 Q-110 74 -101 9Z";
  const rim = path(outline,coat,5);
  if(back) return rim+both(s=>oval(s*28,-26,6,10,c.dark));
  if(species==="monkey") return rim+
    path("M0 64 C-116 65 -80 6 -76 0 C-82 -51 -26 -62 0 -36 C25 -62 83 -49 76 0 C85 11 104 65 0 64Z",ivory)+
    path("M-36 -53 Q-26 -63 -7 -61 Q-15 -62 -17 -71 Q4 -66 7 -57 Q8 -66 17 -67 Q17 -55 29 -54 Q1 -56 -3 -46 Q-11 -56 -36 -53Z",c.dark);
  if(species==="dragon") return rim+
    path("M-93 24 Q-95 61 0 65 Q90 63 95 24 Q66 39 42 29 C18 13 -15 13 -42 29 Q-65 39 -93 24Z",ivory)+
    spark(0,-41,12)+both(s=>g(`scale(${s} 1)`,path("M19 -42 Q31 -43 37 -31 Q25 -30 19 -42Z",c.dark),
    oval(69,-19,6,5,c.dark),oval(76,-8,4,3.5,c.dark),line("M50 -47 Q60 -44 66 -36",5,"#deffdf")));
  return rim+
    path("M0 -9 C25 0 17 26 56 31 Q76 28 93 33 Q90 59 32 64 Q0 68 -32 64 Q-90 59 -93 33 Q-76 28 -56 31 C-17 26 -25 0 0 -9Z",ivory)+
    path("M-10 -69 Q0 -70 10 -69 L6 -43 Q0 -30 -6 -43Z",c.dark)+
    both(s=>g(`scale(${s} 1)`,path("M23 -68 L42 -63 Q33 -34 23 -40Z M96 -10 Q74 -7 82 1 L99 2Z M101 11 Q75 10 83 18 L98 21Z",c.dark),
    line("M52 -46 Q60 -43 67 -36",5,"#ffe8b9")));
}

function eyes(side, p) {
  const {happy, asleep, stress, blink, look, curious} = p;
  return g(at(side*43,7+2*side*look),
    happy ? line("M-13 2 Q0 -14 13 2",6,eye)
    : asleep ? line("M-14 -1 Q0 10 14 -1",5,eye)
    : g(`scale(1 ${Math.max(.08,1-blink)}) translate(${look*6} 0)`,
      oval(0,0,curious?16:14,curious?21:18,eye),
      oval(1,8,10,7,"#915237"),oval(0,3,10,11,eye),
      oval(-5,-7,5.8,6.1,"#fff"),oval(5,6,2.8,2.8,"#fff9e7")),
    stress ? line(`M${side*8} -29 q${side*-7} 5 ${side*-15} 0`,4,eye) :
      curious ? line("M-8 -27 Q0 -32 7 -29",3.5,eye):"");
}

function face(species,c,p) {
  const {happy,asleep,stress,open}=p;
  const cat=species==="cat", dragon=species==="dragon";
  const mouth = open ? g(at(0,22)+` scale(1 ${open})`,
     path("M-11 0 Q0 3 11 0 Q9 18 0 18 Q-9 18 -11 0Z",eye,3.5),
     path("M-7 10 Q0 5 7 10 Q1 20 -7 10Z",blush)) :
    asleep ? oval(0,28,5,4,eye) :
    stress ? line("M-9 28 Q0 19 9 28",4,eye) :
    cat?line("M-14 22 Q-8 30 0 21 Q8 30 14 22",3.7,eye) :
    line("M-11 22 Q0 33 11 22",4,eye);
  return both(s => eyes(s,p) + oval(s*64,25,15,8.5,blush) +
      line(`M${s*64-5} 27l3 -5m5 5l3 -5`,2.5,"#ffd4ae")+
      (cat?g(`scale(${s} 1)`,line("M88 23l25 -7M88 32l21 5",3.3)): ""))+
    (dragon ? both(s=>oval(s*9,14,2.6,3,c.ink)) :
      cat?path("M-6 14 Q0 11 6 14 Q0 24 -6 14Z",eye,2,eye):both(s=>oval(s*4,13,2,2.4,"#ab6654")))+
    mouth+(dragon&&!asleep&&!stress&&!happy?path("M7 26 L12 32 L15 23",milk,2.3):"");
}

// 身体、尾巴、四肢与头部使用独立支点，前爪按肩膀到目标点的方向抬起。
function body(c, back) {
  return path("M-55 58 Q-62 31 -43 -4 L43 -4 Q62 31 55 58 Q50 85 0 83 Q-50 85 -55 58Z",coat,5)+
    (back?"":oval(0,55,34,24,ivory))+
    path("M-44 2 Q0 -8 47 2 L48 21 Q9 43 -43 24Z",c.ribbon,4)+
    path("M-44 14 Q5 31 46 11 L45 20 Q6 38 -42 23Z",c.edge)+
    path("M-40 18 Q-79 12 -77 29 Q-69 32 -72 43 Q-49 42 -40 18Z",c.ribbon,4)+
    (back?"":oval(0,30,11.8,12,gold,3.7)+oval(-3,26,4,3,milk)+
      line("M-10 32 Q0 28 10 32 M0 32V40",2.8)+oval(0,37,2.4,2.4,c.ink));
}

function arm(s, c, x, y, palm) {
  const ax = s*41, ay = 221;
  const d = `M${ax} ${ay} Q${ax+s*15} ${(ay+y)/2} ${x} ${y}`;
  return line(d,34)+line(d,24,c.fur)+oval(x,y,19,18,ivory,4.5)+
    (palm?g(at(x,y,s*-16),oval(0,4,8,6,blush),oval(-9,-4,3,3.8,blush),
      oval(0,-8,3.2,3.8,blush),oval(9,-4,3,3.8,blush)):
    line(`M${x-5} ${y+15}v-5m9 5v-5`,2.6));
}

function extras(clip, beat, bob, pulse) {
  switch (clip) {
    case "thinking":
      return [0,1,2].map(i => oval(229+i*23,43-i*5+3*bob,6,6,milk,3)).join("");
    case "waiting":
      return g(at(282,45+4*bob,11),line("M-14 -8 C-15 -30 19 -29 15 -8 C14 2 0 -1 0 11",15),
        line("M-14 -8 C-15 -30 19 -29 15 -8 C14 2 0 -1 0 11",8,gold),oval(0,26,6,6,gold,3.5));
    case "sleeping":
      return g(at(243,61-6*beat,10),line("M-9 -11 H9 L-9 10 H9 M20 -36 H46 L20 -9 H46",9),
        line("M-9 -11 H9 L-9 10 H9 M20 -36 H46 L20 -9 H46",3.7,milk));
    case "error":
      return g(at(249,86+5*bob,10),path("M0 -19Q-26 14 0 16Q25 14 0 -19Z","#94d9ff",4),oval(-4,6,3,4,"#fff"));
    case "dance":
      return g(at(38,78+9*beat,-10),oval(-6,7,10,7,cornflower,3),
        path("M0 5 V-24 L19 -21 L18 -11 L5 -14 V6Z",cornflower,3))+
        spark(276,102+5*bob,9+3*beat);
    case "click-response": case "finger-heart": case "nose-boop":
      return heart(258,48-13*pulse,pulse*1.18);
    case "celebrating": case "jump": case "clap":
      return spark(31,135+6*beat,12+3*bob)+spark(274,67-8*beat,14-4*bob)+spark(259,40,5+2*bob);
    case "working":
      return both(s=>g(at(160+s*90,267+4*s*beat,s*20),line("M-7 -3 L7 3 M-9 8 L-2 11",3.5)));
    default: return "";
  }
}
const cornflower = "#a99df3";

export function renderFriend(species, clip, t) {
  const c=coats[species];
  if (!c || !Number.isFinite(t)) throw new Error("Invalid pose");
  const a=t*Math.PI*2, bob=sin(a), beat=sin(2*a), pulse=(1-cos(a))/2, hop=Math.max(0,-cos(a));
  const is=(...clips)=>clips.includes(clip);
  const back=is("spin")&&cos(a)<0;
  const asleep=is("sleeping")||is("yawn","bow","stretch","rub-face")&&pulse>.45;
  const happy=is("celebrating","dance","clap")||is("click-response","jump","finger-heart","nose-boop")&&pulse>.26;
  const stress=is("error");
  const nod=is("working")?3*beat:is("bow")?29*pulse:is("nose-boop")?9*pulse:is("sleeping")?24:0;
  const lift=is("jump")?hop*19:is("celebrating")?17*pulse:is("dance")?6*beat*beat:is("stretch")?10*pulse:0;
  const sway=is("dance")?bob*14:is("click-response")?beat*6*pulse:0;
  const tilt=is("waiting","thinking")?-8-2*bob:is("head-tilt")?15*pulse:is("dance")?8*bob:
    is("scratch-ear")?10*pulse:is("error")?5:is("rub-face","click-response")?beat*7*pulse:is("sleeping")?8:1.8*bob;
  const look=is("look-around")?bob*1.4:is("thinking")?-.9:is("working")?beat*.5:is("spin")?sin(a):0;
  const headY=141+nod+3*bob;
  const blink=Math.exp(-Math.pow((t-.68)*30,2));
  const pose={happy,asleep,stress,blink,look,curious:is("waiting","thinking","nose-boop"),
    open:is("yawn")?1.55*pulse:happy?.94:is("waiting")?.57:0};
  const paw=(s)=>{
    let x=42, y=244+2*bob, palm=false;
    if(is("waiting","wave") && s===-1) {
      const raise=is("wave")?Math.min(1,4*pulse):.86+.08*bob;
      x+=raise*(57+11*sin(3*a));y-=raise*(62+6*beat);palm=true;
    }
    if(is("thinking")&&s===1){x=12;y=196+3*bob}
    if(is("nose-boop")&&s===1){x+=pulse*8;y-=pulse*56;palm=true}
    if(is("click-response","celebrating","jump","stretch")){
      const raise=is("celebrating")?.86+.14*beat:pulse;
      x+=raise*(is("stretch")?36:50); y-=raise*(is("stretch")?93:61);palm=true;
    }
    if(is("working","knead","dance")){
      x+=is("dance")?20:0;
      y+=is("dance")?-15+24*s*beat:13+s*beat*11;
    }
    if(is("finger-heart","clap")){
      x-=is("clap")?(23-10*cos(3*a))*Math.min(1,6*pulse):29*pulse;
      y-=pulse*18;
    }
    if(is("rub-face")){x+=pulse*17;y-=pulse*(67+7*s*sin(a*3))}
    if(is("scratch-ear")&&s===1){x+=pulse*46;y-=pulse*(113+10*sin(a*4))}
    if(asleep&&is("sleeping")){x=23;y=267}
    return arm(s,c,s*x,y,palm);
  };
  const rotation=is("spin")?.82+.18*Math.abs(cos(a)):1;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="320" viewBox="0 0 320 320" color="${c.ink}" stroke-linecap="round" stroke-linejoin="round">`+
    colors(c)+oval(160,292,75-lift,8,"#64382925")+
    g(at(sway,-lift),
      is("spin")?g(`translate(160 0) scale(${cos(a)} 1) translate(-160 0)`,tail(species,c,bob)):tail(species,c,bob),
      g(`translate(160 0) scale(${rotation} 1)`,
        g(at(0,200),body(c,back)),
        both(s=>g(at(38*s,276+(is("dance")?Math.min(0,s*beat*13):0),-s*9),
          oval(0,0,24,18,ivory,4.7),line("M-6 15v-6 M5 15v-6",2.8))),
        is("sleeping")?both(paw):"",
        g(at(look*8,headY,tilt),
          ears(species,c,2*beat+12*blink),headShape(species,c,back),
          back?"":g(at(look*5,2+nod*.2),face(species,c,pose))),
        back||is("sleeping")?"":both(paw)))+
    extras(clip,beat,bob,pulse)+"</svg>";
}
