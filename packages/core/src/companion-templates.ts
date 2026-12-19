import type { CompanionCharacter, CompanionUtterance } from "./companion-types.js";
export interface CompanionTemplate {
  id: string;
  theme: string;
  text: string;
  actionId: string | null;
  hours: readonly number[];
}
/** 随应用发行的原创角色台词，不推断用户行为。动作缺省为纯文字。 */
const catLines = [
  { "id": "company_1", "theme": "company", "text": "小招在这里，陪你把今天慢慢展开。", "actionId": null, "hours": [] },
  { "id": "company_2", "theme": "company", "text": "不用急着回应，我在旁边安静待着。", "actionId": null, "hours": [] },
  { "id": "company_3", "theme": "company", "text": "给今天留一点空白，也留一只小招。", "actionId": null, "hours": [] },
  { "id": "company_4", "theme": "company", "text": "我把尾巴收好了，这一小块桌面就交给我。", "actionId": null, "hours": [] },
  { "id": "stretch_1", "theme": "stretch", "text": "我先伸个懒腰，陪你慢慢来。", "actionId": "stretch", "hours": [] },
  { "id": "stretch_2", "theme": "stretch", "text": "爪子往前伸一伸，小招的伸展时间到了。", "actionId": "stretch", "hours": [] },
  { "id": "stretch_3", "theme": "stretch", "text": "把肩膀放松一点也不错，我先示范一个懒腰。", "actionId": "stretch", "hours": [] },
  { "id": "stretch_4", "theme": "stretch", "text": "小招抖抖耳朵，换个舒服的姿势。", "actionId": null, "hours": [] },
  { "id": "cheer_1", "theme": "cheer", "text": "先走一小步也很好，小招给你招招手。", "actionId": "wave", "hours": [] },
  { "id": "cheer_2", "theme": "cheer", "text": "今天的好运先放这里，随时可以来拿。", "actionId": null, "hours": [] },
  { "id": "cheer_3", "theme": "cheer", "text": "给正在尝试的你，送一朵小小的纸花。", "actionId": null, "hours": [] },
  { "id": "cheer_4", "theme": "cheer", "text": "小招举爪：愿下一步比想象中顺利。", "actionId": null, "hours": [] },
  { "id": "quiet_1", "theme": "quiet", "text": "我把爪子垫在下巴底下，安静一会儿。", "actionId": null, "hours": [] },
  { "id": "quiet_2", "theme": "quiet", "text": "安静也是一种很舒服的相处方式。", "actionId": null, "hours": [] },
  { "id": "quiet_3", "theme": "quiet", "text": "这一刻不说大道理，小招只负责待在这里。", "actionId": null, "hours": [] },
  { "id": "quiet_4", "theme": "quiet", "text": "让思绪慢一点，我陪你守着这片小角落。", "actionId": null, "hours": [] },
  { "id": "play_1", "theme": "play", "text": "如果桌面有阳光，小招想在那里打个滚。", "actionId": null, "hours": [] },
  { "id": "play_2", "theme": "play", "text": "小招认真考虑了一下：今天也要做一只好猫。", "actionId": null, "hours": [] },
  { "id": "play_3", "theme": "play", "text": "给想象中的小鱼干排个队，第一条留给好运。", "actionId": null, "hours": [] },
  { "id": "play_4", "theme": "play", "text": "我练习了一次招财手势，感觉还挺像那么回事。", "actionId": null, "hours": [] },
  { "id": "greeting_1", "theme": "greeting", "text": "早呀，伸个懒腰，今天也请多关照。", "actionId": "stretch", "hours": [5, 6, 7, 8, 9, 10] },
  { "id": "greeting_2", "theme": "greeting", "text": "午间好，愿这一小段时光轻松些。", "actionId": null, "hours": [11, 12, 13] },
  { "id": "greeting_3", "theme": "greeting", "text": "下午好，趁爪子还没睡着，跟你招招手。", "actionId": "wave", "hours": [14, 15, 16, 17, 18] },
  { "id": "greeting_4", "theme": "greeting", "text": "夜里很静，正好听我呼噜噜。", "actionId": null, "hours": [19, 20, 21, 22, 23, 0, 1, 2, 3, 4] },
] as const satisfies readonly CompanionTemplate[];

// 沿用橘子猫已有的 ID、时段与动作。新增主题时由类型检查提醒补齐另外两只的台词。
export const companionTemplates: readonly CompanionTemplate[] = catLines;
type OtherCharacter = Exclude<CompanionCharacter, "cat">;
const lines: Record<OtherCharacter, Record<typeof catLines[number]["id"], string>> = {
  starlight: {
    company_1: "我在这儿值星，铃铛先用爪子捂好。",
    company_2: "桌角有一小块光，刚好够我坐下。",
    company_3: "小招把星图摊平了。你慢慢想，我慢慢看。",
    company_4: "我往旁边挪了半步，给你的灵感留个座。",
    stretch_1: "抬头望一眼远处吧，我也转转耳朵。",
    stretch_2: "伸个懒腰，差点够到北斗星的勺柄。",
    stretch_3: "松松肩，给脖子也放个小假。",
    stretch_4: "我把尾巴伸直，量了量窗外那束光。",
    cheer_1: "给今天的小进展画一颗星，大小正合适。",
    cheer_2: "刚捡到一颗流星，许愿的机会留给你。",
    cheer_3: "手伸出来，接一颗亮晶晶的糖。",
    cheer_4: "先走一小步也好。星座也是一点点连起来的。",
    quiet_1: "铃铛收好啦。我在这儿听风。",
    quiet_2: "让眼睛歇一小会儿，星星不会跑远。",
    quiet_3: "我把星图翻到空白页，留给你发发呆。",
    quiet_4: "轻轻合上手账，留一角月光当书签。",
    play_1: "刚才那颗星眨了眼，我也眨回去了。",
    play_2: "你说，把星星串成项链，会不会有点烫？",
    play_3: "影子学我摇尾巴，居然一次都没慢过。",
    play_4: "我给自己的脚印取了个名字，叫小爪座。",
    greeting_1: "早呀，晨星把值班的小铃铛交给我了。",
    greeting_2: "中午好，我把最暖和的窗台分你一半。",
    greeting_3: "下午好，小招带着一杯星星冰茶来啦。",
    greeting_4: "夜色正好。今天的最后一颗星，留给好梦。",
  },
  monkey: {
    company_1: "桃桃来啦！我坐在这根树枝上，刚好能看见你。",
    company_2: "不用腾手招呼我，我正忙着剥一颗小栗子。",
    company_3: "桌角这块空地，够我翻半个跟头。",
    company_4: "尾巴绕好啦，保证不扫到你的键盘。",
    stretch_1: "左手够一够，右手够一够，差一点就摘到桃子了！",
    stretch_2: "看我把胳膊伸得长长的，像不像一座吊桥？",
    stretch_3: "肩膀抖两下，树叶簌簌落下来。",
    stretch_4: "刚挠完耳朵，又想伸个大懒腰。",
    cheer_1: "来，隔空击个掌！啪！",
    cheer_2: "送你一颗脆桃，咬一口会咔嚓响。",
    cheer_3: "我在树梢给你留了个看日落的好位置。",
    cheer_4: "这一跳没够着也没事，旁边还有根矮树枝。",
    quiet_1: "嘘，桃桃把鼓掌换成了一个小小的点头。",
    quiet_2: "我数一会儿桃核，数到哪儿算哪儿。",
    quiet_3: "今天学树懒，先从坐着不动开始。",
    quiet_4: "树叶底下凉快，我在这儿歇会儿。",
    play_1: "要是能从窗口荡到窗口，我肯定第一个报名！",
    play_2: "桃桃今天的绝活是用尾巴画问号。",
    play_3: "猜猜哪只手里有桃子？嘿嘿，两只都有。",
    play_4: "我试着单手鼓掌，结果挠到了自己的脑袋。",
    greeting_1: "早呀！桃桃从树梢一路蹦下来啦。",
    greeting_2: "中午好，分你半颗刚洗好的桃子。",
    greeting_3: "下午好！我在这边挥手，你看见了吗？",
    greeting_4: "晚啦，桃桃轻手轻脚地爬回小吊床。",
  },
  dragon: {
    company_1: "青团探出角尖，想看看今天的新鲜事。",
    company_2: "我在旁边守着，听见风声就动一动耳朵。",
    company_3: "留一点点地方给我，刚好可以盘成一圈。",
    company_4: "尾巴尖收进来啦，腾出来的地方给你。",
    stretch_1: "从角尖一直伸到尾巴尖，原来我有这么长！",
    stretch_2: "小爪往前探一探，能摸到一片云吗？",
    stretch_3: "我把背上的小鳞片一片片舒展开。",
    stretch_4: "扭扭脖子，让两只角都晒晒太阳。",
    cheer_1: "青团朝你挥挥爪，顺手送来一阵小顺风。",
    cheer_2: "我攒了一小团云，捏成了好运的形状。",
    cheer_3: "这片亮晶晶的鳞片，送给愿意试一试的你。",
    cheer_4: "山顶有点远，先飞到那棵树旁边也很好。",
    quiet_1: "我把小角藏进云里，安安静静陪一会儿。",
    quiet_2: "青团在听一颗露珠慢慢滑过叶子。",
    quiet_3: "风停了，小龙也盘好尾巴歇一歇。",
    quiet_4: "我守着这片小角落，只留一只耳朵听风。",
    play_1: "如果云有味道，会不会像刚蒸好的青团？",
    play_2: "小龙的两只角，能不能收到星星的悄悄话？",
    play_3: "我吹了一个泡泡，里面装着一座小山。",
    play_4: "刚学会把尾巴卷成一朵云，还差一点蓬松。",
    greeting_1: "早呀，青团从晨雾里钻出来啦。",
    greeting_2: "午安，我找了片大叶子，刚好够遮两个人。",
    greeting_3: "下午好，远处挥动的那截小尾巴是我。",
    greeting_4: "夜深了，我把角尖的星光调暗一点。",
  },
};
function characterLines(character: OtherCharacter): readonly CompanionTemplate[] {
  return catLines.map(line => ({ ...line, id: `${character}_${line.id}`, text: lines[character][line.id] }));
}
const byCharacter = { cat: companionTemplates, monkey: characterLines("monkey"), dragon: characterLines("dragon"), starlight: characterLines("starlight") };

export function companionTemplatesFor(character: CompanionCharacter = "cat"): readonly CompanionTemplate[] {
  return byCharacter[character];
}

export function selectCompanionTemplate(input: {
  mode: CompanionUtterance["mode"];
  hour: number;
  dayKey?: string;
  excludedIds: ReadonlySet<string>;
  lastTheme: string | null;
  lastTemplateId: string | null;
}, templates: readonly CompanionTemplate[]): CompanionTemplate | null {
  const pool = templates.filter(t => t.hours.length === 0 || t.hours.includes(input.hour));
  const manual = input.mode === "manual";
  const eligible = pool.filter(t => t.id !== input.lastTemplateId && (manual || t.theme !== input.lastTheme));
  const fresh = eligible.filter(t => !input.excludedIds.has(t.id));
  // 手动池耗尽时才复用。先选主题再选句子，避免每天只循环目录开头的几条。
  const candidates = manual && !fresh.length ? eligible : fresh;
  if (!candidates.length) return null;
  const previousTheme = manual ? templates.find(t => t.id === input.lastTemplateId)?.theme : input.lastTheme;
  const themes = [...new Set(pool.map(t => t.theme))];
  const previous = themes.findIndex(theme => theme === previousTheme);
  // 只使用本地日期的序号做轮换，不参与跨日预算或时钟计算。
  const parsed = input.dayKey ? Date.parse(input.dayKey) : 0;
  const day = Number.isFinite(parsed) ? Math.abs(Math.floor(parsed / 86_400_000)) : 0;
  const offset = previous >= 0 ? previous + 1 : day + Math.floor(input.hour / 4);
  for (let i = 0; i < themes.length; i++) {
    const theme = themes[(offset + i) % themes.length];
    const lines = candidates.filter(t => t.theme === theme);
    if (lines.length) return lines[day % lines.length]!;
  }
  return null;
}
