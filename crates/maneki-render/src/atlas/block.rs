//! 仅用于进程内部、可随机访问的无损 PBGRA 缓存。每块独立展开，跳帧不依赖前序帧。
//! 每块首像素原样保存，此后每个像素由两个标志位指明长度。以 G 的变化量为基准，
//! 另存 B、R 相对它的偏差和 alpha 的变化量。所有计算在模 256 下可逆。
//!
//! | 字节 | G 变化 | B、R 偏差各占 | alpha 变化 |
//! |---|---|---|---|
//! | 1 | 4 位 | 2 位 | 恒为 0 |
//! | 2 | 6 位 | 4 位 | 2 位 |
//! | 3 | 8 位 | 6 位 | 4 位 |
//! | 4 | 原始 PBGRA，无法精确表示时直接回退 | | |

pub(super) const WIDTH: usize = 8;
pub(super) const MAX_BYTES: usize = 2 + 4 * WIDTH;

pub(super) fn encode<'a>(pixels: &[u32], out: &'a mut [u8; MAX_BYTES]) -> &'a [u8] {
    debug_assert!((1..=WIDTH).contains(&pixels.len()));
    let mut previous = pixels[0].to_le_bytes();
    // 孤立的边缘像素不需要标志位。
    if pixels.len() == 1 {
        out[..4].copy_from_slice(&previous);
        return &out[..4];
    }
    let mut mask = 0u16;
    out[2..6].copy_from_slice(&previous);
    let mut pos = 6;
    for (i, pixel) in pixels[1..].iter().enumerate() {
        let [b, g, r, a] = pixel.to_le_bytes();
        let dg = g.wrapping_sub(previous[1]);
        let dr = r.wrapping_sub(previous[2]).wrapping_sub(dg);
        let db = b.wrapping_sub(previous[0]).wrapping_sub(dg);
        let da = a.wrapping_sub(previous[3]);
        // 给有符号差值加上半个范围再比较。例如 [-8, 7] 偏置到 [0, 15]。
        let len = if da == 0
            && dg.wrapping_add(8) < 16
            && (dr.wrapping_add(2) | db.wrapping_add(2)) < 4
        {
            out[pos] = dg.wrapping_add(8) | (dr.wrapping_add(2) << 4) | (db.wrapping_add(2) << 6);
            1
        } else if da.wrapping_add(2) < 4
            && dg.wrapping_add(32) < 64
            && (dr.wrapping_add(8) | db.wrapping_add(8)) < 16
        {
            out[pos] = dg.wrapping_add(32) | (da.wrapping_add(2) << 6);
            out[pos + 1] = dr.wrapping_add(8) | (db.wrapping_add(8) << 4);
            2
        } else if da.wrapping_add(8) < 16 && (dr.wrapping_add(32) | db.wrapping_add(32)) < 64 {
            let da = da.wrapping_add(8);
            out[pos] = dg;
            out[pos + 1] = dr.wrapping_add(32) | (da << 6);
            out[pos + 2] = db.wrapping_add(32) | ((da >> 2) << 6);
            3
        } else {
            out[pos..pos + 4].copy_from_slice(&[b, g, r, a]);
            4
        };
        mask |= ((len - 1) as u16) << (2 * i);
        pos += len;
        previous = [b, g, r, a];
    }
    out[..2].copy_from_slice(&mask.to_le_bytes());
    &out[..pos]
}
/// 消费一个像素块，返回同一行中尚未使用的数据。
pub(super) fn decode<'a>(dst: &mut [u32], src: &'a [u8]) -> Option<&'a [u8]> {
    debug_assert!((1..=WIDTH).contains(&dst.len()));
    let mut mask = u16::from_le_bytes(src.get(..2)?.try_into().ok()?);
    let mut pos = if dst.len() > 1 { 2 } else { 0 };
    let mut previous: [u8; 4] = src.get(pos..pos + 4)?.try_into().ok()?;
    dst[0] = u32::from_le_bytes(previous);
    pos += 4;
    for pixel in &mut dst[1..] {
        let tag = mask & 3;
        mask >>= 2;
        if tag == 3 {
            previous = src.get(pos..pos + 4)?.try_into().ok()?;
        } else {
            let x = *src.get(pos)?;
            let (dg, db, dr, da) = match tag {
                0 => (
                    (x & 15).wrapping_sub(8),
                    (x >> 6).wrapping_sub(2),
                    ((x >> 4) & 3).wrapping_sub(2),
                    0,
                ),
                1 => {
                    let y = *src.get(pos + 1)?;
                    (
                        (x & 63).wrapping_sub(32),
                        (y >> 4).wrapping_sub(8),
                        (y & 15).wrapping_sub(8),
                        (x >> 6).wrapping_sub(2),
                    )
                }
                _ => {
                    let y = *src.get(pos + 1)?;
                    let z = *src.get(pos + 2)?;
                    (
                        x,
                        (z & 63).wrapping_sub(32),
                        (y & 63).wrapping_sub(32),
                        ((y >> 6) | ((z >> 6) << 2)).wrapping_sub(8),
                    )
                }
            };
            previous = [
                previous[0].wrapping_add(db).wrapping_add(dg),
                previous[1].wrapping_add(dg),
                previous[2].wrapping_add(dr).wrapping_add(dg),
                previous[3].wrapping_add(da),
            ];
        }
        *pixel = u32::from_le_bytes(previous);
        pos += tag as usize + 1;
    }
    Some(&src[pos..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_large_channel_changes_round_trip_including_wrapped_differences() {
        let mut buf = [0; MAX_BYTES];
        let mut dst = [0; WIDTH];
        for channel in 0..4 {
            for value in 0..=255u32 {
                let v = value << (8 * channel);
                let row = [v, 0, !v, !v, 0xfefe_fefe, 0xffff_ffff, 0x0101_0101, v];
                for n in 1..=WIDTH {
                    let bytes = encode(&row[..n], &mut buf);
                    assert_eq!(decode(&mut dst[..n], bytes), Some(&[][..]));
                    assert_eq!(dst[..n], row[..n]);
                    assert!(decode(&mut dst[..n], &bytes[..bytes.len() - 1]).is_none());
                }
            }
        }
        assert_eq!(encode(&[0xff11_1111; WIDTH], &mut buf).len(), 13);
    }
}
