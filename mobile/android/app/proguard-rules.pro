# rustls-platform-verifier JNI callbacks from Rust (iroh TLS)
-keep,includedescriptorclasses class org.rustls.platformverifier.** { *; }

# JNA's native code looks up its own classes, nested ones included, by name
-keep class com.sun.jna.** { *; }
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
