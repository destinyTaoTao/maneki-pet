// 仅在此处接触 libvpx ABI。两个 VP9 解码器的生存期等于一个已校验的片段。
#include <stdint.h>
#include <stdlib.h>
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>

enum { SIDE = 384 };

typedef struct {
    vpx_codec_ctx_t color;
    vpx_codec_ctx_t alpha;
} ClipDecoder;

ClipDecoder *maneki_vp9_open(void) {
    if (vpx_codec_version() != ((1 << 16) | (17 << 8))) return NULL;
    ClipDecoder *clip = calloc(1, sizeof(*clip));
    if (!clip) return NULL;
    const vpx_codec_dec_cfg_t config = {1, SIDE, SIDE};
    if (vpx_codec_dec_init(&clip->color, vpx_codec_vp9_dx(), &config, 0) != VPX_CODEC_OK) {
        free(clip);
        return NULL;
    }
    if (vpx_codec_dec_init(&clip->alpha, vpx_codec_vp9_dx(), &config, 0) != VPX_CODEC_OK) {
        vpx_codec_destroy(&clip->color);
        free(clip);
        return NULL;
    }
    return clip;
}

void maneki_vp9_close(ClipDecoder *clip) {
    vpx_codec_destroy(&clip->alpha);
    vpx_codec_destroy(&clip->color);
    free(clip);
}

static const vpx_image_t *frame(vpx_codec_ctx_t *ctx, const uint8_t *input, unsigned int length) {
    vpx_codec_iter_t iter = NULL;
    if (vpx_codec_decode(ctx, input, length, NULL, 0) != VPX_CODEC_OK) return NULL;
    const vpx_image_t *image = vpx_codec_get_frame(ctx, &iter);
    if (!image || image->fmt != VPX_IMG_FMT_I420 || image->bit_depth != 8 ||
        image->d_w != SIDE || image->d_h != SIDE || image->x_chroma_shift != 1 ||
        image->y_chroma_shift != 1 || vpx_codec_get_frame(ctx, &iter)) return NULL;
    for (int i = 0; i < 3; ++i) {
        if (!image->planes[i] || image->stride[i] < (i ? SIDE / 2 : SIDE) || image->stride[i] > 4096) return NULL;
    }
    return image;
}

static uint32_t channel(int value, int opacity) {
    const int rgb = (value + 128) >> 8;
    const int bounded = rgb < 0 ? 0 : (rgb > 255 ? 255 : rgb);
    return (uint32_t)((bounded * opacity + 127) / 255);
}

// 8 位 BT.601 有限范围。Alpha 使用附加帧的原始亮度平面；仅在此处做一次预乘。
int maneki_vp9_write(ClipDecoder *clip, const uint8_t *rgb, uint32_t rgb_len,
                     const uint8_t *mask, uint32_t mask_len, uint32_t *dst, uint32_t stride) {
    const vpx_image_t *image = frame(&clip->color, rgb, rgb_len);
    const vpx_image_t *alpha = frame(&clip->alpha, mask, mask_len);
    if (!image || !alpha || (stride != SIDE && stride != SIDE * 3)) return 0;
    for (int y = 0; y < SIDE; ++y) {
        const uint8_t *luma = image->planes[0] + y * image->stride[0];
        const uint8_t *u = image->planes[1] + (y / 2) * image->stride[1];
        const uint8_t *v = image->planes[2] + (y / 2) * image->stride[2];
        const uint8_t *a = alpha->planes[0] + y * alpha->stride[0];
        for (int x = 0; x < SIDE; ++x) {
            if (a[x] == 0) { dst[y * stride + x] = 0; continue; }
            const int yy = 298 * (luma[x] - 16), cb = u[x / 2] - 128, cr = v[x / 2] - 128;
            const uint32_t r = channel(yy + 409 * cr, a[x]);
            const uint32_t g = channel(yy - 100 * cb - 208 * cr, a[x]);
            const uint32_t b = channel(yy + 516 * cb, a[x]);
            dst[y * stride + x] = ((uint32_t)a[x] << 24) | (r << 16) | (g << 8) | b;
        }
    }
    return 1;
}
