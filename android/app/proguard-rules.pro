# Keep kotlinx.serialization classes and WebRTC / jni_zero JNI hooks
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

-keep,includedescriptorclasses class com.salinha.p2p.webrtc.**$$serializer { *; }
-keepclassmembers class com.salinha.p2p.webrtc.** {
    *** Companion;
}

-keep class com.salinha.p2p.state.RoomViewModel {
    public <init>(android.app.Application);
}

-keep class org.webrtc.** { *; }
-keepclassmembers class org.webrtc.** { *; }
-dontwarn org.webrtc.**

# WebRTC M150+ native library (libjingle_peerconnection_so.so) looks up org.jni_zero via JNI on load
-keep class org.jni_zero.** { *; }
-keepclassmembers class org.jni_zero.** { *; }
-dontwarn org.jni_zero.**
