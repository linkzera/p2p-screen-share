# Keep kotlinx.serialization classes and WebRTC JNI hooks
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.SerializationKt

-keepclassmembers class kotlinx.serialization.json.** {
    *** Companion;
}
-keepclasseswithmembers class kotlinx.serialization.json.** {
    kotlinx.serialization.KSerializer serializer(...);
}

-keep,includedescriptorclasses class com.salinha.p2p.protocol.**$$serializer { *; }
-keepclassmembers class com.salinha.p2p.protocol.** {
    *** Companion;
}

-keep class org.webrtc.** { *; }
-dontwarn org.webrtc.**
