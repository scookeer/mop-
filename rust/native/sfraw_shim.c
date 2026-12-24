/* sfraw shim: LibRaw C API -> flat metadata struct for Rust FFI.
 * LibRaw itself stays C++ (vendored, CDDL-1.0); this file is the entire
 * native glue surface. Struct layout must match camraw.rs SfRawMeta. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "libraw/libraw.h"

typedef struct {
    int32_t raw_width, raw_height;
    int32_t width, height;          /* visible area */
    int32_t left_margin, top_margin;
    int32_t flip;
    int32_t colors;
    int32_t is_foveon;
    int32_t xtrans;                 /* 1 if X-Trans pattern present */
    int32_t filters;                /* dcraw filters bitmask (as int32) */
    int32_t color00, color01, color10, color11; /* libraw_COLOR at (0,0).. */
    int32_t raw_bps;
    int32_t dng_version;
    double black;                   /* color.black */
    double cblack[4];               /* per-channel black correction */
    double maximum;
    double data_maximum;
    double linear_max[4];
    double dng_black;
    double fuji_black[4];
    double cam_mul[4];
    double pre_mul[4];
    double cam_xyz[4][3];           /* camera RGB -> XYZ */
    double rgb_cam[3][4];           /* camera -> sRGB */
    double cmatrix[3][4];           /* color data read from file */
    char make[64];
    char model[64];
    char cdesc[8];
    char unpack_name[96];
    char xtrans_pat[37];            /* 6x6 chars + NUL */
    double border_black[4];         /* 光学黑边框中位数, 按 raw 相位 (y&1)*2+(x&1); 0=无边框 */
    double border_black_all;        /* 边框全体中位数 */
    int32_t border_count;           /* 参与估计的边框像素数 */
} SfRawMeta;

static void fill_meta(libraw_data_t *lr, SfRawMeta *m) {
    memset(m, 0, sizeof(*m));
    m->raw_width = lr->sizes.raw_width;
    m->raw_height = lr->sizes.raw_height;
    m->width = lr->sizes.width;
    m->height = lr->sizes.height;
    m->left_margin = lr->sizes.left_margin;
    m->top_margin = lr->sizes.top_margin;
    m->flip = lr->sizes.flip;
    m->colors = lr->idata.colors;
    m->is_foveon = (int32_t)lr->idata.is_foveon;
    m->filters = (int32_t)lr->idata.filters;
    m->dng_version = (int32_t)lr->idata.dng_version;
    m->raw_bps = (int32_t)lr->color.raw_bps;
    m->color00 = libraw_COLOR(lr, 0, 0);
    m->color01 = libraw_COLOR(lr, 0, 1);
    m->color10 = libraw_COLOR(lr, 1, 0);
    m->color11 = libraw_COLOR(lr, 1, 1);
    int xt = 0;
    for (int i = 0; i < 6; i++)
        for (int j = 0; j < 6; j++) {
            m->xtrans_pat[i * 6 + j] = lr->idata.xtrans[i][j];
            if (lr->idata.xtrans[i][j]) xt = 1;
        }
    m->xtrans = xt;
    m->black = lr->color.black;
    m->dng_black = lr->color.dng_levels.dng_black;
    for (int i = 0; i < 4; i++) m->fuji_black[i] = lr->makernotes.fuji.BlackLevel[i + 1];
    for (int i = 0; i < 4; i++) {
        m->cblack[i] = lr->color.cblack[i];
        m->linear_max[i] = lr->color.linear_max[i];
        m->cam_mul[i] = lr->color.cam_mul[i];
        m->pre_mul[i] = lr->color.pre_mul[i];
    }
    m->maximum = lr->color.maximum;
    m->data_maximum = lr->color.data_maximum;
    for (int i = 0; i < 4; i++)
        for (int j = 0; j < 3; j++) m->cam_xyz[i][j] = lr->color.cam_xyz[i][j];
    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 4; j++) {
            m->rgb_cam[i][j] = lr->color.rgb_cam[i][j];
            m->cmatrix[i][j] = lr->color.cmatrix[i][j];
        }
    snprintf(m->make, sizeof(m->make), "%s", lr->idata.make);
    snprintf(m->model, sizeof(m->model), "%s", lr->idata.model);
    snprintf(m->cdesc, sizeof(m->cdesc), "%s", lr->idata.cdesc);
    const char *un = libraw_unpack_function_name(lr);
    snprintf(m->unpack_name, sizeof(m->unpack_name), "%s", un ? un : "");
}

static int set_err(char *err, int err_len, int rc) {
    if (err && err_len > 0)
        snprintf(err, (size_t)err_len, "%s (code %d)", libraw_strerror(rc), rc);
    return rc;
}

static int cmp_u16(const void *a, const void *b) {
    uint16_t x = *(const uint16_t *)a, y = *(const uint16_t *)b;
    return (x > y) - (x < y);
}

/* 光学黑边框估计: raw 区在可见区之外的像素是遮蔽像素, 中位数即黑电平。
 * LibRaw snapshot 对富士 RAF / Pentax DNG 的 color.black 返回 0,
 * 用边框估计兜底 (v67.4.25 阻塞项一)。只在解码后调用。 */
static void estimate_border_black(libraw_data_t *lr, SfRawMeta *m) {
    m->border_count = 0;
    m->border_black_all = 0;
    for (int i = 0; i < 4; i++) m->border_black[i] = 0;
    if (!lr->rawdata.raw_image) return;
    int rw = lr->sizes.raw_width, rh = lr->sizes.raw_height;
    int vx0 = m->left_margin, vy0 = m->top_margin;
    int vx1 = vx0 + m->width, vy1 = vy0 + m->height;
    if (rw <= 0 || rh <= 0) return;
    size_t pitch = lr->sizes.raw_pitch ? lr->sizes.raw_pitch / 2 : (size_t)rw;
    size_t cap = (size_t)rw * (size_t)rh;
    uint16_t *all = (uint16_t *)malloc(cap * sizeof(uint16_t));
    if (!all) return;
    size_t n = 0;
    size_t counts[4] = {0, 0, 0, 0};
    for (int y = 0; y < rh; y++) {
        const uint16_t *row = lr->rawdata.raw_image + (size_t)y * pitch;
        for (int x = 0; x < rw; x++) {
            if (x >= vx0 && x < vx1 && y >= vy0 && y < vy1) continue;
            all[n++] = row[x];
            counts[(y & 1) * 2 + (x & 1)]++;
        }
    }
    if (n < 256) { free(all); return; }
    /* 全体中位数 (排序副本的相位分组在下面另算, 这里先取全体) */
    uint16_t *sorted = (uint16_t *)malloc(n * sizeof(uint16_t));
    if (!sorted) { free(all); return; }
    memcpy(sorted, all, n * sizeof(uint16_t));
    qsort(sorted, n, sizeof(uint16_t), cmp_u16);
    m->border_black_all = sorted[n / 2];
    free(sorted);
    /* 按相位分组中位数: 稳定划分后逐组排序 */
    size_t offsets[4], pos[4];
    size_t acc = 0;
    for (int i = 0; i < 4; i++) { offsets[i] = acc; pos[i] = acc; acc += counts[i]; }
    uint16_t *grouped = (uint16_t *)malloc(n * sizeof(uint16_t));
    if (!grouped) { free(all); return; }
    size_t idx = 0;
    for (int y = 0; y < rh; y++)
        for (int x = 0; x < rw; x++) {
            if (x >= vx0 && x < vx1 && y >= vy0 && y < vy1) continue;
            grouped[pos[(y & 1) * 2 + (x & 1)]++] = all[idx++];
        }
    for (int i = 0; i < 4; i++) {
        if (counts[i] < 64) continue;
        qsort(grouped + offsets[i], counts[i], sizeof(uint16_t), cmp_u16);
        m->border_black[i] = grouped[offsets[i] + counts[i] / 2];
    }
    free(grouped);
    free(all);
    m->border_count = (int32_t)(n > 2000000000u ? 2000000000u : n);
}

const char *sfraw_libraw_version(void) { return libraw_version(); }

int sfraw_probe(const char *path, SfRawMeta *out, char *err, int err_len) {
    libraw_data_t *lr = libraw_init(0);
    if (!lr) return set_err(err, err_len, -1000);
    int rc = libraw_open_file(lr, path);
    if (rc == 0) fill_meta(lr, out);
    libraw_close(lr);
    return rc == 0 ? 0 : set_err(err, err_len, rc);
}

/* kind: 0=single-channel bayer, 1=color4, 2=color3, 3=float,
 *       4=float3, 5=float4, -1=none.
 * For kind 0, copies the visible area (width x height, offset by
 * margins) into bayer if capacity suffices. Other kinds: no copy. */
int sfraw_decode(const char *path, SfRawMeta *out, uint16_t *bayer,
                 size_t bayer_cap, int32_t *kind, char *err, int err_len) {
    *kind = -1;
    libraw_data_t *lr = libraw_init(0);
    if (!lr) return set_err(err, err_len, -1000);
    int rc = libraw_open_file(lr, path);
    if (rc == 0) rc = libraw_unpack(lr);
    if (rc != 0) {
        libraw_close(lr);
        return set_err(err, err_len, rc);
    }
    fill_meta(lr, out);
    estimate_border_black(lr, out);
    /* unpack 后 rawdata.color 是保存副本, 个别品牌黑电平只在那里 */
    if (out->black == 0 && lr->rawdata.color.black != 0)
        out->black = lr->rawdata.color.black;
    for (int i = 0; i < 4; i++)
        if (out->cblack[i] == 0 && lr->rawdata.color.cblack[i] != 0)
            out->cblack[i] = lr->rawdata.color.cblack[i];
    if (out->dng_black == 0)
        out->dng_black = lr->rawdata.color.dng_levels.dng_black;
    if (lr->rawdata.raw_image) *kind = 0;
    else if (lr->rawdata.color4_image) *kind = 1;
    else if (lr->rawdata.color3_image) *kind = 2;
    else if (lr->rawdata.float_image) *kind = 3;
    else if (lr->rawdata.float3_image) *kind = 4;
    else if (lr->rawdata.float4_image) *kind = 5;
    if (*kind == 0 && bayer) {
        size_t need = (size_t)out->width * (size_t)out->height;
        if (bayer_cap < need) {
            libraw_close(lr);
            if (err && err_len > 0)
                snprintf(err, (size_t)err_len, "bayer buffer too small: cap %zu need %zu",
                         bayer_cap, need);
            return -1001;
        }
        size_t pitch = lr->sizes.raw_pitch ? lr->sizes.raw_pitch / 2
                                            : (size_t)out->raw_width;
        for (int32_t y = 0; y < out->height; y++) {
            const uint16_t *src = lr->rawdata.raw_image +
                (size_t)(y + out->top_margin) * pitch + out->left_margin;
            memcpy(bayer + (size_t)y * out->width, src,
                   (size_t)out->width * sizeof(uint16_t));
        }
    }
    libraw_close(lr);
    return 0;
}
