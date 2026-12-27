import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";

// ffprobe 只接收已通过动作包校验的管道输入。校验十六进制字段的偏移和长度，跳过右侧 ASCII 栏。
function packetBytes(dump) {
  if (typeof dump !== "string" || !dump) throw new Error("ffprobe must expose Matroska block_additional_data");
  const hex = [];
  let size = 0;
  for (const line of dump.split(/\r?\n/)) {
    if (!line) continue;
    const encoded = line.slice(10, 49).replaceAll(" ", "");
    if (!/^[\da-f]{8}: /.test(line) || parseInt(line.slice(0, 8), 16) !== size ||
        !/^(?:[\da-f]{2}){1,16}$/.test(encoded)) throw new Error("Invalid ffprobe packet");
    hex.push(encoded);
    size += encoded.length / 2;
  }
  if (!size || size > 1024 * 1024) throw new Error("Invalid VP9 packet size");
  return Buffer.from(hex.join(""), "hex");
}

export function packVp9(input) {
  const { streams, packets } = JSON.parse(execFileSync("ffprobe", [
    "-v", "error", "-show_entries",
    "stream=codec_name,width,height,r_frame_rate:stream_tags=alpha_mode:packet=pts_time,size,data,data_hash:packet_side_data=block_additional_id,block_additional_data",
    "-show_data", "-show_data_hash", "sha256", "-of", "json",
    "-protocol_whitelist", "pipe", "-f", "webm", "-i", "pipe:0",
  ], { input, timeout: 30_000, windowsHide: true, maxBuffer: 12 * 1024 * 1024 }));
  const stream = streams[0];
  if (streams.length !== 1 || stream.codec_name !== "vp9" || stream.width !== 384 ||
      stream.height !== 384 || stream.r_frame_rate !== "30/1" || stream.tags?.alpha_mode !== "1" ||
      !packets.length || packets.length > 120 || packets.length % 3) throw new Error("Invalid VP9 clip");
  const parts = [];
  for (const [index, packet] of packets.entries()) {
    const extra = packet.side_data_list;
    if (extra?.length !== 1 || Number(extra[0].block_additional_id) !== 1 ||
        Number(packet.pts_time) !== Math.round(index * 1000 / 30) / 1000) throw new Error("Missing alpha or invalid frame timestamp");
    const color = packetBytes(packet.data);
    const alpha = packetBytes(extra[0].block_additional_data);
    if (color.length !== Number(packet.size) || packet.data_hash !== "SHA256:" + createHash("sha256").update(color).digest("hex")) {
      throw new Error("Invalid VP9 packet hash");
    }
    const lengths = Buffer.alloc(8);
    lengths.writeUInt32LE(color.length);
    lengths.writeUInt32LE(alpha.length, 4);
    parts.push(lengths, color, alpha);
  }
  return { bytes: Buffer.concat(parts), frames: packets.length };
}
