import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MusicDance } from "./music-dance.js";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

function setup() {
  const values = new Map<string, string>();
  const options = {
    storage: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => { values.set(key, value); },
    },
    playing: vi.fn(async () => true),
    canDance: vi.fn(() => true),
    dance: vi.fn(),
    stop: vi.fn(),
  };
  return { music: new MusicDance(options), options };
}

it("默认不查播放状态，显式开启后仅在空闲时查询，暂停后不续播", async () => {
  const { music, options } = setup();
  music.setAvailable(true);
  await music.check();
  expect(options.playing).not.toHaveBeenCalled();
  music.setEnabled(true);
  expect(new MusicDance(options).isEnabled()).toBe(true);
  options.canDance.mockReturnValueOnce(false);
  await music.check();
  expect(options.playing).not.toHaveBeenCalled();
  await music.check();
  expect(options.dance).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(4999);
  await music.check();
  expect(options.playing).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(1);
  options.playing.mockResolvedValueOnce(false);
  await music.check();
  expect(options.playing).toHaveBeenCalledTimes(2);
  expect(options.dance).toHaveBeenCalledOnce();
  music.setEnabled(false);
  expect(new MusicDance(options).isEnabled()).toBe(false);
  expect(options.stop).toHaveBeenCalledOnce();
});

it("勿扰、隐藏或交互后丢弃在途结果，不重叠读取", async () => {
  const { music, options } = setup();
  let finish!: (playing: boolean) => void;
  options.playing.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  music.setEnabled(true);
  music.setAvailable(true);
  const reading = music.check();
  vi.advanceTimersByTime(8000);
  music.setAvailable(false);
  expect(options.stop).toHaveBeenCalledOnce();
  music.setAvailable(true);
  await music.check();
  expect(options.playing).toHaveBeenCalledOnce();
  finish(true);
  await reading;
  expect(options.dance).not.toHaveBeenCalled();
  await music.check();
  expect(options.dance).toHaveBeenCalledOnce();
});

it("媒体服务失败后退避一分钟，恢复后重新检查动作是否空闲", async () => {
  const { music, options } = setup();
  music.setEnabled(true);
  music.setAvailable(true);
  options.playing.mockRejectedValueOnce(new Error("unavailable"));
  await music.check();
  expect(music.unavailable).toBe(true);
  vi.advanceTimersByTime(59999);
  await music.check();
  expect(options.playing).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(1);
  options.canDance.mockReturnValueOnce(true).mockReturnValueOnce(false);
  await music.check();
  expect(music.unavailable).toBe(false);
  expect(options.dance).not.toHaveBeenCalled();
});
