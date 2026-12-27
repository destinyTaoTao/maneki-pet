import { execFileSync } from "node:child_process";

// 输入只来自 emitBuiltinAssets 已验证的字节。只开放管道，FFmpeg 不再重新打开源文件。
export function makeAtlas(input) {
  const source = ["-protocol_whitelist", "pipe", "-f", "webm", "-i", "pipe:0"];
  const options = { input, timeout: 30_000, windowsHide: true, maxBuffer: 20 * 1024 * 1024 };
  const { streams } = JSON.parse(execFileSync("ffprobe", [
    "-v", "error", "-count_packets", "-show_entries",
    "stream=codec_name,width,height,r_frame_rate,nb_read_packets:stream_tags=alpha_mode",
    "-of", "json", ...source,
  ], { ...options, maxBuffer: 16_384 }));
  const stream = streams[0];
  const frames = Number(stream?.nb_read_packets);
  if (streams.length !== 1 || stream.codec_name !== "vp9" || stream.width !== 384 ||
      stream.height !== 384 || stream.r_frame_rate !== "30/1" || stream.tags?.alpha_mode !== "1" ||
      !Number.isInteger(frames) || frames <= 0 || frames > 120 || frames % 3 !== 0) {
    throw new Error("Expected a built-in 384 px, 30 fps VP9 alpha clip");
  }
  // 保留透明通道与全部原帧。三列宽便于 WIC 按行流式读取，避免整段展开。
  const png = execFileSync("ffmpeg", [
    "-nostdin", "-loglevel", "error", "-xerror", "-threads", "2", "-c:v", "libvpx-vp9", ...source,
    "-an", "-sn", "-dn", "-vf", "format=rgba,tile=3x" + frames / 3,
    "-c:v", "png", "-compression_level", "3", "-pred", "sub", "-f", "image2pipe", "pipe:1",
  ], options);
  if (png.readUInt32BE(16) !== 1152 || png.readUInt32BE(20) !== frames / 3 * 384 ||
      png[24] !== 8 || png[25] !== 6) throw new Error("Unexpected atlas size or color format");
  return { png, frames };
}
