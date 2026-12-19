import { petVariantForPack } from "./pet-wardrobe.js";

interface PetBehavior {
  idleSeconds: number;
  idle: string[];
  approach: string[];
  tap: string[];
  cheer: string;
}

const standard: PetBehavior = {
  idleSeconds: 90,
  idle: ["stretch", "knead", "rub-face", "scratch-ear"],
  approach: [],
  tap: ["click-response", "nose-boop", "wave"],
  cheer: "clap",
};

const characters: Record<string, PetBehavior> = {
  starlight: {
    ...standard,
    idleSeconds: 95,
    idle: ["stretch", "head-tilt", "rub-face", "yawn"],
    approach: ["wave", "finger-heart"],
    tap: ["finger-heart", "click-response", "nose-boop", "wave"],
    cheer: "clap",
  },
  cat: {
    ...standard,
    idleSeconds: 110,
    idle: ["stretch", "knead", "yawn", "rub-face"],
    approach: ["nose-boop", "rub-face"],
  },
  monkey: {
    idleSeconds: 70,
    idle: ["scratch-ear", "look-around", "stretch", "rub-face"],
    approach: ["wave", "finger-heart"],
    tap: ["wave", "finger-heart", "jump", "click-response"],
    cheer: "jump",
  },
  dragon: {
    idleSeconds: 85,
    idle: ["look-around", "head-tilt", "stretch", "scratch-ear"],
    approach: ["head-tilt", "look-around"],
    tap: ["nose-boop", "head-tilt", "look-around", "wave"],
    cheer: "clap",
  },
};

export function petBehavior(packId: string): PetBehavior {
  return characters[petVariantForPack(packId)] ?? standard;
}

/** 夜间只调整自发动作。主动点播、工作阶段和等待提醒继续由各自的入口决定。 */
export function idleBehavior(character: PetBehavior, hour: number) {
  if (character === standard || (hour >= 7 && hour < 23)) return character;
  return { idleSeconds: character.idleSeconds * 2, idle: ["yawn", "rub-face", "stretch"], approach: ["head-tilt"] };
}
