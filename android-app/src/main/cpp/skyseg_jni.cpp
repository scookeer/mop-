#include <jni.h>
#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#include "ncnn/net.h"

namespace {
std::mutex g_net_mu;
ncnn::Net g_skynet;
bool g_loaded = false;
std::string g_loaded_param;
std::string g_loaded_bin;

// 2026-12-30 魅族20 实证: 同进程第二次推理在 libomp
// __kmp_affinity_initialize 断言 abort (SIGABRT, tombstone 两次同栈),
// v71 的 Net clear+重载治不了这一层。首次并行区 fork 前关掉
// libomp affinity 初始化; 384x384 小模型 2 线程绑核收益可忽略。
// setenv overwrite=0: 不覆盖外部已设环境。
void disable_omp_affinity_once() {
    static std::once_flag flag;
    std::call_once(flag, [] {
        setenv("KMP_AFFINITY", "disabled", 0);
        setenv("OMP_PROC_BIND", "false", 0);
    });
}

bool ensure_loaded(const std::string& param_path, const std::string& bin_path, bool use_vulkan) {
    // v71: 同进程第二次推理必崩 (延时连跑第二趟崩在 mask_model 与
    // mask_render 之间的 segmentSky, 无 Java CRASH 行 = native 崩溃/
    // OOM 杀进程)。全局 Net 跨趟复用是唯一跨趟残留的 native 状态:
    // 每趟 clear+重载 (模型仅 2.2MB, 加载远小于推理), 不跨趟保留
    // extractor/blob 分配器状态。g_loaded* 仅作诊断保留。
    (void)g_loaded; (void)g_loaded_param; (void)g_loaded_bin;
    g_skynet.clear();
    g_skynet.opt.use_vulkan_compute = use_vulkan;
    g_skynet.opt.num_threads = 2; // v71: 须 load_param 前设; ex.set_num_threads 是 no-op (ncnn 警告实证), 旧代码实际全核推理
    g_skynet.opt.use_fp16_storage = true;
    g_skynet.opt.use_fp16_arithmetic = true;
    if (g_skynet.load_param(param_path.c_str()) != 0) {
        g_loaded = false;
        return false;
    }
    if (g_skynet.load_model(bin_path.c_str()) != 0) {
        g_loaded = false;
        return false;
    }
    g_loaded_param = param_path;
    g_loaded_bin = bin_path;
    g_loaded = true;
    return true;
}
} // namespace

extern "C" JNIEXPORT jfloatArray JNICALL
Java_com_muse_starfieldstacker_NcnnSkySemanticSegmenter_nativeSegmentSky(
    JNIEnv* env,
    jobject /*thiz*/,
    jstring j_param_path,
    jstring j_bin_path,
    jintArray j_argb,
    jint src_w,
    jint src_h,
    jboolean j_use_vulkan
) {
    if (!j_param_path || !j_bin_path || !j_argb || src_w <= 0 || src_h <= 0) {
        return nullptr;
    }
    const jsize expected_len = src_w * src_h;
    if (env->GetArrayLength(j_argb) != expected_len) {
        return nullptr;
    }

    const char* c_param = env->GetStringUTFChars(j_param_path, nullptr);
    const char* c_bin = env->GetStringUTFChars(j_bin_path, nullptr);
    std::string param_path = c_param ? c_param : "";
    std::string bin_path = c_bin ? c_bin : "";
    if (c_param) env->ReleaseStringUTFChars(j_param_path, c_param);
    if (c_bin) env->ReleaseStringUTFChars(j_bin_path, c_bin);

    std::lock_guard<std::mutex> lock(g_net_mu);
    disable_omp_affinity_once();
    if (!ensure_loaded(param_path, bin_path, j_use_vulkan == JNI_TRUE)) {
        // Fallback to CPU if Vulkan initialization failed on a device driver
        if (j_use_vulkan == JNI_TRUE && !ensure_loaded(param_path, bin_path, false)) {
            return nullptr;
        }
        if (j_use_vulkan != JNI_TRUE) {
            return nullptr;
        }
    }

    // Convert Android ARGB_8888 (0xAARRGGBB) -> packed RGB888 buffer
    jint* argb = env->GetIntArrayElements(j_argb, nullptr);
    if (!argb) {
        return nullptr;
    }
    std::vector<unsigned char> rgb(static_cast<size_t>(expected_len) * 3);
    for (jsize i = 0; i < expected_len; ++i) {
        const unsigned int p = static_cast<unsigned int>(argb[i]);
        rgb[i * 3 + 0] = static_cast<unsigned char>((p >> 16) & 0xFF);
        rgb[i * 3 + 1] = static_cast<unsigned char>((p >> 8) & 0xFF);
        rgb[i * 3 + 2] = static_cast<unsigned char>(p & 0xFF);
    }
    env->ReleaseIntArrayElements(j_argb, argb, JNI_ABORT);

    // Exact preprocessing from skyseg-ncnn.cpp.in: 384x384 RGB, ImageNet mean/norm
    ncnn::Mat in = ncnn::Mat::from_pixels_resize(
        rgb.data(),
        ncnn::Mat::PIXEL_RGB,
        static_cast<int>(src_w),
        static_cast<int>(src_h),
        384,
        384
    );
    const float mean_vals[3] = {0.485f * 255.f, 0.456f * 255.f, 0.406f * 255.f};
    const float norm_vals[3] = {1.f / 0.229f / 255.f, 1.f / 0.224f / 255.f, 1.f / 0.225f / 255.f};
    in.substract_mean_normalize(mean_vals, norm_vals);

    ncnn::Extractor ex = g_skynet.create_extractor();
    ex.set_light_mode(true);
    // 线程数由 net.opt.num_threads=2 控制; Extractor::set_num_threads
    // 已证 no-op 且新版 ncnn 已移除该 API, 不再调用。
    if (ex.input("input.1", in) != 0) {
        return nullptr;
    }
    ncnn::Mat out;
    if (ex.extract("1959", out) != 0 || out.w <= 0 || out.h <= 0) {
        return nullptr;
    }

    const int out_n = out.w * out.h;
    std::vector<jfloat> probs(static_cast<size_t>(out_n));
    const float* src_ptr = static_cast<const float*>(out.data);
    for (int i = 0; i < out_n; ++i) {
        const float v = src_ptr[i];
        probs[i] = std::isfinite(v) ? std::max(0.0f, std::min(1.0f, v)) : 0.5f;
    }

    // Encode [out_w, out_h, p0, p1, ...] so Kotlin knows the exact model output dimensions.
    jfloatArray result = env->NewFloatArray(out_n + 2);
    if (!result) {
        return nullptr;
    }
    jfloat header[2] = {static_cast<jfloat>(out.w), static_cast<jfloat>(out.h)};
    env->SetFloatArrayRegion(result, 0, 2, header);
    env->SetFloatArrayRegion(result, 2, out_n, probs.data());
    return result;
}

// full25 starless ncnn 实验档 (副本, 默认关): 复用同一 ncnn
// 运行时; 每 tile clear+重载 (同 skyseg v71 教训, 不跨趟保留
// Net 状态); 输入/输出 CHW 3x512x512 float, in0/out0,
// fp16 arithmetic/packed 开, storage 关 (宿主同门 fp16 臂口径)。
extern "C" JNIEXPORT jfloatArray JNICALL
Java_com_muse_starfieldstacker_NcnnStarlessProvider_nativeStarlessTile(
    JNIEnv* env,
    jobject /*thiz*/,
    jstring j_param_path,
    jstring j_bin_path,
    jfloatArray j_input
) {
    const int TILE = 512;
    if (!j_param_path || !j_bin_path || !j_input) return nullptr;
    if (env->GetArrayLength(j_input) != 3 * TILE * TILE) return nullptr;
    const char* c_param = env->GetStringUTFChars(j_param_path, nullptr);
    const char* c_bin = env->GetStringUTFChars(j_bin_path, nullptr);
    std::string param_path = c_param ? c_param : "";
    std::string bin_path = c_bin ? c_bin : "";
    if (c_param) env->ReleaseStringUTFChars(j_param_path, c_param);
    if (c_bin) env->ReleaseStringUTFChars(j_bin_path, c_bin);

    std::lock_guard<std::mutex> lock(g_net_mu);
    disable_omp_affinity_once();
    static ncnn::Net net;
    net.clear();
    net.opt.use_vulkan_compute = false;
    net.opt.num_threads = 2;
    net.opt.use_fp16_storage = false;
    net.opt.use_fp16_arithmetic = true;
    net.opt.use_fp16_packed = true;
    net.opt.use_int8_storage = false;
    net.opt.use_int8_arithmetic = false;
    if (net.load_param(param_path.c_str()) != 0) return nullptr;
    if (net.load_model(bin_path.c_str()) != 0) return nullptr;

    ncnn::Mat in(TILE, TILE, 3);
    jfloat* input = env->GetFloatArrayElements(j_input, nullptr);
    if (!input) return nullptr;
    for (int c = 0; c < 3; c++)
        std::memcpy(in.channel(c), input + c * TILE * TILE,
                    sizeof(float) * TILE * TILE);
    env->ReleaseFloatArrayElements(j_input, input, JNI_ABORT);

    ncnn::Extractor ex = net.create_extractor();
    ex.set_light_mode(true);
    if (ex.input("in0", in) != 0) return nullptr;
    ncnn::Mat out;
    if (ex.extract("out0", out) != 0) return nullptr;
    if (out.w != TILE || out.h != TILE || out.c != 3) return nullptr;
    jfloatArray result = env->NewFloatArray(3 * TILE * TILE);
    if (!result) return nullptr;
    for (int c = 0; c < 3; c++)
        env->SetFloatArrayRegion(result, c * TILE * TILE, TILE * TILE,
                                 static_cast<const float*>(out.channel(c)));
    return result;
}
