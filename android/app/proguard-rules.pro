# ---------------------------------------------------------------------------
# sherpa-onnx：JNI 侧用 GetFieldID 按【字段名】反射读配置类
#
# com.k2fsa.sherpa.onnx 的 C++ 层（offline-recognizer.cc 等）是通过
# env->GetFieldID(cls, "decodingMethod", ...) 这种硬编码名字去读 Kotlin data class
# 的字段的。R8 一混淆字段名，真机上就会报：
#   failed to get field Id for decodingmethod
# 表现为「预加载模型失败 / 语音识别初始化失败」，debug 包（不混淆）反而正常。
#
# AAR 里没有带 consumer keep 规则，只能在这里整包保留。
# 代价很小：这个包只有薄薄一层 JNI 胶水，真正的模型和推理都在 native 里。
# ---------------------------------------------------------------------------
-keep class com.k2fsa.sherpa.onnx.** { *; }
-keepclassmembers class com.k2fsa.sherpa.onnx.** { *; }

# ONNX Runtime Android JNI 回调类保留
-keep class ai.onnxruntime.** { *; }
-keepclassmembers class ai.onnxruntime.** { *; }
