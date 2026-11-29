# rustls-platform-verifier JNI callbacks from Rust (iroh TLS)
-keep,includedescriptorclasses class org.rustls.platformverifier.** { *; }

# JNA / UniFFI FFI bridge
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.** { *; }
-keep class uniffi.sikemux_mobile.** { *; }
-dontwarn java.awt.*

# kotlinx.serialization
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.AnnotationsKt
-keepclassmembers class kotlinx.serialization.json.** {
    *** Companion;
}
-keepclasseswithmembers class kotlinx.serialization.json.** {
    kotlinx.serialization.KSerializer serializer(...);
}
-keep,includedescriptorclasses class com.nodelike.sikemux.**$$serializer { *; }
-keepclassmembers class com.nodelike.sikemux.** {
    *** Companion;
}
-keepclasseswithmembers class com.nodelike.sikemux.** {
    kotlinx.serialization.KSerializer serializer(...);
}

# Kotlin 2.1+ stdlib annotation
-dontwarn kotlin.MustUseReturnValues
