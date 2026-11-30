# rustls-platform-verifier JNI callbacks from Rust (iroh TLS)
-keep,includedescriptorclasses class org.rustls.platformverifier.** { *; }

# JNA core runtime and native proxy/struct/callback reflection contract
-keep class com.sun.jna.Native { *; }
-keep class com.sun.jna.NativeLibrary { *; }
-keep class com.sun.jna.Pointer { *; }
-keep class com.sun.jna.Memory { *; }
-keep class com.sun.jna.Structure { *; }
-keep class com.sun.jna.Callback { *; }
-keep class com.sun.jna.CallbackProxy { *; }
-keep class com.sun.jna.CallbackReference { *; }
-keep class com.sun.jna.Function { *; }
-keep class com.sun.jna.Library { *; }
-keep class com.sun.jna.IntegerType { *; }
-keep class com.sun.jna.NativeMapped { *; }
-keep class com.sun.jna.Platform { *; }
-keep class com.sun.jna.FromNativeContext { *; }
-keep class com.sun.jna.ToNativeContext { *; }
-keep class com.sun.jna.FunctionMapper { *; }
-keep class com.sun.jna.TypeMapper { *; }
-keep class * implements com.sun.jna.Library { *; }
-keep class * implements com.sun.jna.Callback { *; }
-keep class * extends com.sun.jna.Structure { *; }
-keepclassmembers class * extends com.sun.jna.Structure {
    public <fields>;
    public <init>(...);
}
-dontwarn java.awt.*
-dontwarn com.sun.jna.platform.**

# UniFFI 0.31 JNA FFI structs, callbacks, and native library bindings
-keep class uniffi.sikemux_mobile.UniffiLib { *; }
-keep class uniffi.sikemux_mobile.UniffiLib$** { *; }
-keep class uniffi.sikemux_mobile.RustBuffer { *; }
-keep class uniffi.sikemux_mobile.RustBuffer$** { *; }
-keep class uniffi.sikemux_mobile.ForeignBytes { *; }
-keep class uniffi.sikemux_mobile.ForeignBytes$** { *; }
-keep class uniffi.sikemux_mobile.UniffiRustCallStatus { *; }
-keep class uniffi.sikemux_mobile.UniffiRustCallStatus$** { *; }
-keep class uniffi.sikemux_mobile.UniffiForeignFuture** { *; }
-keep class uniffi.sikemux_mobile.UniffiVTable** { *; }
-keep class uniffi.sikemux_mobile.*Callback* { *; }

# kotlinx.serialization (consumer rules from kotlinx-serialization-core keep reachable serializers)
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.AnnotationsKt

# Kotlin 2.1+ stdlib annotation
-dontwarn kotlin.MustUseReturnValues

# OkHttp optional platform integrations
-dontwarn okhttp3.internal.platform.**
-dontwarn org.conscrypt.**
-dontwarn org.openjsse.**
-dontwarn org.bouncycastle.**

# Strip verbose/debug logs in release builds
-assumenosideeffects class android.util.Log {
    public static int v(...);
    public static int d(...);
}
