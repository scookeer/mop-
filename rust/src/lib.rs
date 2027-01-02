#[cfg(feature = "camraw")]
pub mod camraw;
pub mod aligner;
pub mod calib;
pub mod detector;
pub mod dng;
pub mod fits;
#[cfg(feature = "devtools")]
pub mod gates;
pub mod half;
pub mod job;
pub mod linear;
pub mod nbcomet;
pub mod pano;
pub mod linear_checkpoint;
pub mod linear_plan_checkpoint;
pub mod linear_checkpoint_bundle;
pub mod post;
pub mod quality;
pub mod satellite;
pub mod posts;
pub mod selfcheck;
pub mod skymask;
pub mod spcc;
pub mod store;
pub mod tiff;
pub mod writers;

// ================= JNI 桥 (手写最小绑定, 零外部 crate) =================
// Java 侧: com.muse.starfieldstacker.NativeEngine.runJob(String specPath,
// String resultPath, ProgressCallback cb) -> int。边界只传文件路径,
// 进度经回调 onProgress(int, int, String) 回传, 不跨界传像素数组。

pub mod progress;

/// 用户取消的类型化 unwind 载荷。取消仍需穿过很深的引擎调用链, 因此用 unwind 实现,
/// 但载荷是专用类型而非字符串约定; resume_unwind 不触发 panic hook, 不会在
/// logcat 里留下伪 panic 信息。必须保持 panic = "unwind" (见 Cargo.toml)。
#[derive(Debug)]
pub struct UserCancel;

/// 触发取消 (不返回)。
pub fn cancel_unwind() -> ! {
    std::panic::resume_unwind(Box::new(UserCancel))
}

/// 载荷是否为用户取消; 否则返回可读的 panic 文案。
pub fn classify_panic(payload: &(dyn std::any::Any + Send)) -> Result<(), String> {
    if payload.downcast_ref::<UserCancel>().is_some() {
        return Ok(());
    }
    Err(payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "未知内部错误".to_string()))
}

/// JNI 函数表槽位 (JNINativeInterface 字段序号)。集中命名并由单元测试按
/// jni.h 的结构规律交叉核对, 避免历史上“数错序号 → 段错误”的事故重演。
pub mod jni_slots {
    pub const DELETE_LOCAL_REF: usize = 23;
    pub const GET_OBJECT_CLASS: usize = 31;
    pub const GET_METHOD_ID: usize = 33;
    pub const CALL_BOOLEAN_METHOD: usize = 37; // 变长参数版 (V=38, A=39)
    pub const NEW_STRING_UTF: usize = 167;
    pub const GET_STRING_UTF_CHARS: usize = 169;
    pub const RELEASE_STRING_UTF_CHARS: usize = 170;

    #[cfg(test)]
    mod tests {
        use super::*;
        /// 按 jni.h 规律推导: 0-3 保留; GetVersion=4 起顺排。
        /// 每种返回类型的 Call*Method 占 3 槽 (变长/V/A),
        /// 类型顺序 Object, Boolean, Byte, Char, Short, Int, Long, Float, Double, Void。
        #[test]
        fn slots_match_jni_header_structure() {
            let get_version = 4;
            // 4 GetVersion,5 DefineClass,6 FindClass,7-9 FromReflected*/ToReflectedMethod,
            // 10 GetSuperclass,11 IsAssignableFrom,12 ToReflectedField,13 Throw,14 ThrowNew,
            // 15-17 Exception*,18 FatalError,19 PushLocalFrame,20 PopLocalFrame,
            // 21 NewGlobalRef,22 DeleteGlobalRef,23 DeleteLocalRef
            assert_eq!(get_version + 19, DELETE_LOCAL_REF);
            // 24 IsSameObject,25 NewLocalRef,26 EnsureLocalCapacity,27 AllocObject,
            // 28-30 NewObject{,V,A},31 GetObjectClass,32 IsInstanceOf,33 GetMethodID
            assert_eq!(DELETE_LOCAL_REF + 8, GET_OBJECT_CLASS);
            assert_eq!(GET_OBJECT_CLASS + 2, GET_METHOD_ID);
            let call_object = GET_METHOD_ID + 1; // 34
            assert_eq!(call_object + 3, CALL_BOOLEAN_METHOD);
            let call_void = call_object + 9 * 3; // Void 是第 10 种类型 -> 61
            assert_eq!(call_void, 61);
            // 61-63 CallVoid*, 64-93 CallNonvirtual* (10 型×3), 94 GetFieldID,
            // 95-103 Get*Field (9), 104-112 Set*Field (9), 113 GetStaticMethodID,
            // 114-143 CallStatic* (30), 144 GetStaticFieldID, 145-153 GetStatic*Field,
            // 154-162 SetStatic*Field, 163 NewString,164 GetStringLength,
            // 165 GetStringChars,166 ReleaseStringChars,167 NewStringUTF,
            // 168 GetStringUTFLength,169 GetStringUTFChars,170 ReleaseStringUTFChars
            let new_string = 163 + 0;
            assert_eq!(new_string + 4, NEW_STRING_UTF);
            assert_eq!(NEW_STRING_UTF + 2, GET_STRING_UTF_CHARS);
            assert_eq!(GET_STRING_UTF_CHARS + 1, RELEASE_STRING_UTF_CHARS);
            // 163 由前面各段累加得出, 防止区间算错
            let n = call_void + 3 + 30 + 1 + 9 + 9 + 1 + 30 + 1 + 9 + 9;
            assert_eq!(n, new_string);
        }
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    #[test]
    fn cancel_payload_is_typed_and_distinct_from_real_panics() {
        let c = std::panic::catch_unwind(|| cancel_unwind()).unwrap_err();
        assert!(classify_panic(c.as_ref()).is_ok());
        let p = std::panic::catch_unwind(|| {
            let v: Vec<i32> = Vec::new();
            let i = v.len() + 3;
            v[i]
        })
        .unwrap_err();
        assert!(classify_panic(p.as_ref()).is_err());
        let legacy = std::panic::catch_unwind(|| panic!("__USER_CANCEL__")).unwrap_err();
        assert!(classify_panic(legacy.as_ref()).is_err(), "旧字符串约定不再被当作取消");
    }
}

#[cfg(target_os = "android")]
mod jni {
    use std::ffi::{c_char, c_void, CString};

    type JNIEnv = c_void;
    type JObject = *mut c_void;
    type JString = *mut c_void;

    unsafe fn table_fn<T>(env: *mut JNIEnv, index: usize) -> T {
        let table = *(env as *const *const *const c_void);
        let ptr = *table.add(index);
        std::mem::transmute_copy(&ptr)
    }

    // JNI local references are scoped to the native call, but repeated
    // progress callbacks can otherwise accumulate one reference per update.
    // DeleteLocalRef is table slot 23 in the JNI specification.
    unsafe fn delete_local_ref(env: *mut JNIEnv, obj: JObject) {
        if !obj.is_null() {
            let delete: unsafe extern "C" fn(*mut JNIEnv, JObject) = table_fn(env, crate::jni_slots::DELETE_LOCAL_REF);
            delete(env, obj);
        }
    }

    // JNI 函数表序号 —— 以 NDK sysroot/usr/include/jni.h 的 struct
    // JNINativeInterface 字段顺序逐项数出 (reserved0-3 占 0-3,
    // GetVersion=4, …, AllocObject=27, NewObject=28, NewObjectV=29,
    // NewObjectA=30, GetObjectClass=31, IsInstanceOf=32,
    // GetMethodID=33, …, CallVoidMethod=61 (变长参数版; 62 是
    // CallVoidMethodV, 须传 va_list, 不可直接传变长参数), …,
    // NewStringUTF=167, GetStringUTFChars=169,
    // ReleaseStringUTFChars=170), 并经主机 JVM harness 端到端验证
    // (用真实 NativeEngine 类加载本库跑 probe/mask_model/stack;
    // HotSpot 崩溃符号 jni_AllocObject 与槽位 27 的对照亦吻合)。
    // 血的教训 (v3.0.3): 曾误数序号为 27/29/57/163/165/166 (漏数
    // 4 项), 导致连非空回调的调用也在 AllocObject 处段错误;
    // 反汇编只能证明"写下去的是这个数", 不能证明数对 —— 改动序号
    // 必须头文件逐项计数 + 真实 JNI 调用双重验证, 缺一不可。
    unsafe fn get_string(env: *mut JNIEnv, s: JString) -> String {
        let get_chars: unsafe extern "C" fn(*mut JNIEnv, JString, *mut u8) -> *const c_char =
            table_fn(env, crate::jni_slots::GET_STRING_UTF_CHARS);
        let rel_chars: unsafe extern "C" fn(*mut JNIEnv, JString, *const c_char) = table_fn(env, crate::jni_slots::RELEASE_STRING_UTF_CHARS);
        let chars = get_chars(env, s, std::ptr::null_mut());
        if chars.is_null() {
            return String::new();
        }
        let out = std::ffi::CStr::from_ptr(chars).to_string_lossy().to_string();
        rel_chars(env, s, chars);
        out
    }

    struct Callback {
        env: *mut JNIEnv,
        obj: JObject,
        mid: *mut c_void,
    }

    impl Callback {
        // V6.1: onProgress 签名改为 (IILjava/lang/String;)Z, 返回 false =
        // Java 侧请求取消。槽位推导: GetMethodID=33 后 Call* 家族按
        // Object(34-36) Boolean(37-39) Byte(40-42) Char(43-45) Short(46-48)
        // Int(49-51) Long(52-54) Float(55-57) Double(58-60) Void(61-63) 排列,
        // 与上方实测过的 CallVoidMethod=61 吻合 -> CallBooleanMethod=37。
        // ⚠ 按本文件老规矩: 上构建机前必须 jni.h 逐项计数 + 真实 JVM
        // harness 调一次 onProgress(..)Z 双重验证槽 37, 不可只信推导。
        fn call(&self, done: i32, total: i32, text: &str) -> bool {
            unsafe {
                let new_str: unsafe extern "C" fn(*mut JNIEnv, *const c_char) -> JString =
                    table_fn(self.env, crate::jni_slots::NEW_STRING_UTF);
                let call_bool: unsafe extern "C" fn(*mut JNIEnv, JObject, *mut c_void, ...) -> u8 =
                    table_fn(self.env, crate::jni_slots::CALL_BOOLEAN_METHOD);
                let ctext = CString::new(text).unwrap_or_else(|_| CString::new("").unwrap());
                let jtext = new_str(self.env, ctext.as_ptr());
                let cont = call_bool(self.env, self.obj, self.mid, done, total, jtext) != 0;
                delete_local_ref(self.env, jtext);
                cont
            }
        }
    }

    // 带 catch_unwind 的守卫执行: 引擎任何 panic (如未验证 DNG 布局
    // 触发的越界索引) 都不得跨 FFI 边界 —— 未拦截的 panic 会 unwind
    // 进 C 帧导致进程 abort (表现为无提示闪退)。拦截后写标准 result
    // 文件 (ok=0 + 错误信息), 由 Java 壳按普通失败提示。
    // 注意: catch_unwind 只拦 Rust panic, 拦不住段错误 (SIGSEGV 等
    // 硬件 fault); 段错误必须靠正确的 JNI 调用本身避免, 且它发生在
    // run_job 被调用之前 (如取参) 时连这里也进不来。
    fn run_guarded(
        spec_p: &std::path::Path,
        result_p: &std::path::Path,
        prog: &mut dyn FnMut(i32, i32, &str),
    ) -> i32 {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::job::run_job(spec_p, result_p, prog)
        }));
        match outcome {
            Ok(rc) => rc,
            Err(payload) => {
                let verdict = crate::classify_panic(payload.as_ref());
                // 取消可能从并行 worker 里抛出, 经 thread::scope 后载荷类型丢失。
                let is_cancel = verdict.is_ok() || crate::progress::aborted();
                let detail = verdict.err().unwrap_or_default();
                let mut r = crate::job::JobResult::new();
                if is_cancel {
                    r.set("ok", "0");
                    r.set("cancelled", "1");
                    r.set("engine_rc", "2");
                    r.set("engine_stage", "cancelled");
                    r.set("engine_stderr_truncated", "0");
                    r.set("error_b64", &crate::job::b64_encode("用户取消".as_bytes()));
                    let _ = std::fs::write(result_p, r.render());
                    return 2;
                }
                r.set("ok", "0");
                r.set("engine_rc", "1");
                r.set("engine_stage", "panic_guard");
                let tail: String = detail.chars().rev().take(2000)
                    .collect::<String>().chars().rev().collect();
                r.set("engine_stderr_truncated",
                    if detail.chars().count() > 2000 { "1" } else { "0" });
                r.set("engine_stderr_tail_b64",
                    &crate::job::b64_encode(tail.as_bytes()));
                r.set(
                    "error_b64",
                    &crate::job::b64_encode(
                        format!(
                            "引擎内部错误（已拦截，未闪退）: {}。请把这组照片的机型与张数反馈给开发者。",
                            detail
                        )
                        .as_bytes(),
                    ),
                );
                let _ = std::fs::write(result_p, r.render());
                1
            }
        }
    }

    #[no_mangle]
    pub extern "C" fn Java_com_muse_starfieldstacker_NativeEngine_runJob(
        env: *mut JNIEnv,
        _cls: JObject,
        spec_path: JString,
        result_path: JString,
        callback: JObject,
    ) -> i32 {
        unsafe {
            let spec = get_string(env, spec_path);
            let result = get_string(env, result_path);
            // 解析回调方法 onProgress(IILjava/lang/String;)Z (V6.1: false=取消请求)。
            // cb=null 是合法调用 (probe/mask_model/mask_render/export
            // 等无进度需求, Java 侧传 null): 严禁对 null 回调调
            // GetObjectClass/GetMethodID —— 解引用空句柄在 ART 与
            // HotSpot 上都是段错误。v3.0.2 真机闪退的真凶即此:
            // 对齐修好、库加载成功之后, 进程死在这里 (当时误判为
            // 函数表序号错误, 序号本身并无问题)。无回调时 cb=None,
            // 进度消息只收不发。
            let cb: Option<Callback> = if callback.is_null() {
                None
            } else {
                let get_class: unsafe extern "C" fn(*mut JNIEnv, JObject) -> JObject =
                    table_fn(env, crate::jni_slots::GET_OBJECT_CLASS);
                let get_mid: unsafe extern "C" fn(
                    *mut JNIEnv,
                    JObject,
                    *const c_char,
                    *const c_char,
                ) -> *mut c_void = table_fn(env, crate::jni_slots::GET_METHOD_ID);
                let clazz = get_class(env, callback);
                if clazz.is_null() {
                    None
                } else {
                    let name = CString::new("onProgress").unwrap();
                    let sig = CString::new("(IILjava/lang/String;)Z").unwrap();
                    let mid = get_mid(env, clazz, name.as_ptr(), sig.as_ptr());
                    delete_local_ref(env, clazz);
                    if mid.is_null() {
                        None
                    } else {
                        Some(Callback { env, obj: callback, mid })
                    }
                }
            };
            // 引擎在 32MB 大栈线程上跑: 安卓 Java 线程默认栈较小
            // (约 1MB), 引擎深调用链有栈溢出段错误风险。进度经 channel
            // 回传到本 JNI 线程再调回调 —— JNIEnv 只属于调用线程,
            // 不可拿到工作线程里用。
            enum Msg {
                Progress(i32, i32, String),
                Done(i32),
            }
            let spec_p = std::path::PathBuf::from(&spec);
            let result_p = std::path::PathBuf::from(&result);
            let (tx, rx) = std::sync::mpsc::channel::<Msg>();
            // V6.1 取消: 接收线程从 Java 回调拿到 false 后置位, 工作线程
            // 在下一次进度发送点 panic, 由 run_guarded 拦截写标准取消
            // result —— 同一条已被验证的 panic 防护路径, 不跨 FFI unwind。
            let abort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let abort_w = std::sync::Arc::clone(&abort);
            crate::progress::reset();
            let worker = std::thread::Builder::new()
                .stack_size(32 * 1024 * 1024)
                .spawn(move || {
                    let mut prog = |d: i32, t: i32, s: &str| {
                        let _ = tx.send(Msg::Progress(d, t, s.to_string()));
                        if abort_w.load(std::sync::atomic::Ordering::Relaxed) {
                            crate::cancel_unwind();
                        }
                    };
                    let rc = run_guarded(&spec_p, &result_p, &mut prog);
                    let _ = tx.send(Msg::Done(rc));
                });
            match worker {
                Ok(handle) => {
                    // 在 JNI 线程收进度并转发回调, 直到工作线程报 Done
                    // 或 channel 断开 (工作线程已退出)。
                    let mut rc = 1;
                    // 没有新进度时每 400ms 重发最后一条: 界面的百分比/用时
                    // 持续走动, 取消请求也能在长阶段中途被读到。
                    let mut overall = crate::progress::Overall::default();
                    let mut last = (0, 0, String::new());
                    loop {
                        match rx.recv_timeout(std::time::Duration::from_millis(400)) {
                            Ok(Msg::Progress(d, t, s)) => last = (d, t, s),
                            Ok(Msg::Done(r)) => {
                                rc = r;
                                break;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                if last.2.is_empty() {
                                    continue;
                                }
                            }
                            Err(_) => break,
                        }
                        if let Some(cb) = &cb {
                            let (v, full) = overall.map(last.0, last.1, &last.2);
                            if !cb.call(v, full, &last.2) {
                                abort.store(true, std::sync::atomic::Ordering::Relaxed);
                                crate::progress::request_abort();
                            }
                        }
                    }
                    let _ = handle.join();
                    rc
                }
                Err(_) => {
                    // 大栈线程建不起来 (极少): 回退到本线程直接跑,
                    // 进度回调直调。
                    let mut prog = |d: i32, t: i32, s: &str| {
                        if let Some(cb) = &cb {
                            if !cb.call(d, t, s) {
                                // V6.1: 与工作线程同一条取消路径
                                crate::cancel_unwind();
                            }
                        }
                    };
                    run_guarded(
                        &std::path::PathBuf::from(&spec),
                        &std::path::PathBuf::from(&result),
                        &mut prog,
                    )
                }
            }
        }
    }
}
